//! Installation layout discovery, NVIDIA GPU probing, `TensorRT` OCR setup,
//! and on-demand broker supervision.
//!
//! Gideon's core remains CPU-only and offline-first. When a Windows+NVIDIA
//! package (carrying `evidence-trt-broker`, `lege-ocr`, and `models/turbo-ocr`)
//! is installed beside the binaries, this module probes the local GPU via
//! `nvidia-smi`, writes a machine-specific `runtime-config.json`, runs
//! `evidence-trt-broker doctor` to compile and cache the `TensorRT` engines for
//! the current GPU/driver/path, and starts the broker on demand when scanned
//! PDFs are queued for OCR.

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Default local broker endpoint shared by the desktop shell and adapters.
pub const DEFAULT_BROKER_ENDPOINT: &str = "evidence-trt";

/// Isolated local broker endpoint used by dev builds and dev installs.
pub const DEV_BROKER_ENDPOINT: &str = "evidence-trt-dev";

/// Marker file placed at the root of a self-contained developer installation so
/// binaries launched from `<dev-root>/bin/` automatically store databases and
/// artifacts in `<dev-root>/data/` instead of the end-user `%LOCALAPPDATA%\Gideon`.
pub const DEV_INSTALL_MARKER: &str = ".gideon-dev";

/// Default model-pack identifier for `TensorRT` document OCR.
pub const DEFAULT_OCR_MODEL_ID: &str = "turbo-ocr";

/// Default model-pack identifier for native CPU speech transcription.
pub const DEFAULT_SPEECH_MODEL_ID: &str = "parakeet-tdt-0.6b-v3";

/// Default model-pack identifier for native CPU/GPU visual finder embeddings.
pub const DEFAULT_EMBED_MODEL_ID: &str = "siglip2-base-patch16-384";

/// Default model-pack identifier for native CPU anonymous speaker diarization.
pub const DEFAULT_DIARIZATION_MODEL_ID: &str = "speaker-turns";

/// Default model-pack identifier for native CPU non-speech acoustic event tagging.
pub const DEFAULT_ACOUSTIC_MODEL_ID: &str = "acoustic-events";

/// Default model-pack identifier for bounded VLM scene skim captioning.
pub const DEFAULT_CAPTION_MODEL_ID: &str = "vlm-scene";

/// File at the install root that pins speech model weights fetched at install
/// time rather than carried in the installer.
pub const SPEECH_RUNTIME_LOCK_FILENAME: &str = "speech-runtime-lock.json";

/// File at the install root that pins visual finder weights fetched at install
/// time rather than carried in the installer.
pub const VISUAL_RUNTIME_LOCK_FILENAME: &str = "visual-runtime-lock.json";

/// File at the install root that pins speaker diarization weights fetched at
/// install time rather than carried in the installer.
pub const DIARIZATION_RUNTIME_LOCK_FILENAME: &str = "diarization-runtime-lock.json";

/// File at the install root that pins acoustic event weights fetched at install
/// time rather than carried in the installer.
pub const ACOUSTIC_RUNTIME_LOCK_FILENAME: &str = "acoustic-runtime-lock.json";

/// File at the install root that pins VLM scene caption weights fetched at
/// install time rather than carried in the installer.
pub const CAPTION_RUNTIME_LOCK_FILENAME: &str = "caption-runtime-lock.json";

const SETUP_STATUS_FILENAME: &str = "ocr-setup-status.json";
const RUNTIME_CONFIG_FILENAME: &str = "runtime-config.json";
const DEFAULT_TENSORRT_VERSION: &str = "10";
const MIN_OCR_VRAM_BUDGET: u64 = 2 * 1024 * 1024 * 1024;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Detected local NVIDIA GPU summary from `nvidia-smi`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NvidiaGpuInfo {
    /// Device name reported by NVIDIA's driver (for example `NVIDIA GeForce RTX 4060`).
    pub name: String,
    /// Total framebuffer memory in MiB.
    pub total_vram_mib: u64,
    /// Installed NVIDIA display driver version string.
    pub driver_version: String,
    /// CUDA compute capability such as `8.9`, which picks the `TensorRT`
    /// engine builder a GPU needs. `None` when the driver is too old to say.
    #[serde(default)]
    pub compute_capability: Option<String>,
}

/// Machine-specific `TensorRT` broker configuration (`runtime-config.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeConfig {
    /// Configuration schema version (`1`).
    pub schema_version: u32,
    /// Maximum resident model bytes admitted by the broker.
    pub vram_budget: u64,
    /// Detected GPU name reported in broker health responses.
    pub gpu: String,
    /// Packaged `TensorRT` major/minor version label.
    pub tensorrt_version: String,
    /// Optional packaged `TensorRT-LLM` version label.
    #[serde(default)]
    pub tensorrt_llm_version: Option<String>,
    /// Installed OCR model identifier.
    pub ocr_model: String,
    /// Immutable OCR model revision from `manifest.json`.
    pub ocr_revision: String,
}

/// File at the install root that pins a `TensorRT` runtime fetched at install
/// time rather than carried in the installer.
pub const TENSORRT_RUNTIME_LOCK_FILENAME: &str = "tensorrt-runtime-lock.json";

/// Pins the `TensorRT` runtime a download-edition install fetches from NVIDIA's
/// public Python package index (`pypi.nvidia.com`): the wheel, and the size and
/// SHA-256 of every member Gideon uses, so nothing fetched is trusted until it
/// matches. Only the members one GPU needs are fetched, and once verified they
/// are added to the OCR pack's checksummed manifest like any shipped file.
///
/// Reading it needs no network; fetching is `gideon-installer`'s job, so the
/// kernel stays offline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TensorRtRuntimeLock {
    /// Lock schema version (`1`).
    pub schema_version: u32,
    /// `TensorRT` version of the pinned wheel, such as `11.5.0.63`.
    pub tensorrt_version: String,
    /// CUDA major version the wheel targets (the `cu13` in its name).
    pub cuda_major: u32,
    /// Oldest NVIDIA display-driver branch that runs that CUDA major.
    pub minimum_driver_major: u32,
    /// The wheel the members come from.
    pub source: TensorRtRuntimeSource,
    /// Model pack (relative to the install root) whose `manifest.json` lists
    /// the fetched files once verified, such as `models/turbo-ocr`.
    pub pack: String,
    /// Where NVIDIA's licence for these files is published.
    pub license_url: String,
    /// Every member Gideon may fetch.
    pub files: Vec<TensorRtRuntimeFile>,
}

/// The pinned wheel on NVIDIA's package index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TensorRtRuntimeSource {
    /// HTTPS URL of the wheel.
    pub url: String,
    /// Exact size in bytes; a different size means NVIDIA replaced the file.
    pub size: u64,
    /// SHA-256 of the whole wheel as NVIDIA's index publishes it.
    pub sha256: String,
}

/// One pinned member of the wheel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TensorRtRuntimeFile {
    /// Path inside the wheel, such as `tensorrt_libs/nvinfer_11.dll`.
    pub member: String,
    /// Destination relative to the install root, with forward slashes.
    pub path: String,
    /// Size in bytes once extracted.
    pub size: u64,
    /// Bytes on the wire (compressed in the wheel), for download estimates.
    pub compressed_size: u64,
    /// SHA-256 of the extracted file.
    pub sha256: String,
    /// The GPU architecture an engine builder serves (`sm89`, or `ptx` for
    /// any architecture without its own); `None` for files every GPU needs.
    #[serde(default)]
    pub architecture: Option<String>,
}

impl TensorRtRuntimeLock {
    /// Reads and validates the lock beside an installation; `Ok(None)` when the
    /// installation carries its runtime and has no lock.
    pub fn read(install_root: &Path) -> std::result::Result<Option<Self>, String> {
        let path = install_root.join(TENSORRT_RUNTIME_LOCK_FILENAME);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("reading {}: {error}", path.display())),
        };
        let lock: Self = serde_json::from_slice(&bytes)
            .map_err(|error| format!("parsing {}: {error}", path.display()))?;
        lock.validate()?;
        Ok(Some(lock))
    }

    /// Rejects a lock that could write outside the install root or pin nothing.
    pub fn validate(&self) -> std::result::Result<(), String> {
        if self.schema_version != 1 {
            return Err(format!(
                "TensorRT runtime lock uses schema {}, expected 1",
                self.schema_version
            ));
        }
        if !self.source.url.starts_with("https://") || !is_sha256(&self.source.sha256) {
            return Err("TensorRT runtime lock needs an https URL and a SHA-256".to_owned());
        }
        if !self.files.iter().any(|file| file.architecture.is_none()) {
            return Err("TensorRT runtime lock pins no runtime library".to_owned());
        }
        for file in &self.files {
            let path = Path::new(&file.path);
            let escapes = path.is_absolute()
                || path
                    .components()
                    .any(|component| !matches!(component, std::path::Component::Normal(_)));
            if escapes || file.path.is_empty() || !is_sha256(&file.sha256) || file.size == 0 {
                return Err(format!(
                    "TensorRT runtime lock has an invalid entry for {}",
                    file.member
                ));
            }
        }
        Ok(())
    }

    /// The files a machine with these GPUs needs: every runtime library, and
    /// for each GPU its own engine builder, or the PTX builder when `TensorRT`
    /// has none for that architecture.
    pub fn files_for(
        &self,
        compute_capabilities: &[String],
    ) -> std::result::Result<Vec<&TensorRtRuntimeFile>, String> {
        if compute_capabilities.is_empty() {
            return Err(
                "the NVIDIA driver does not report the GPU's compute capability; update the driver"
                    .to_owned(),
            );
        }
        let mut chosen: Vec<&TensorRtRuntimeFile> = self
            .files
            .iter()
            .filter(|file| file.architecture.is_none())
            .collect();
        for capability in compute_capabilities {
            let tag = format!("sm{}", capability.replace('.', ""));
            let builder = self
                .builder(&tag)
                .or_else(|| self.builder("ptx"))
                .ok_or_else(|| {
                    format!(
                        "TensorRT {} has no engine builder for compute capability {capability}",
                        self.tensorrt_version
                    )
                })?;
            if !chosen.iter().any(|file| file.member == builder.member) {
                chosen.push(builder);
            }
        }
        Ok(chosen)
    }

    fn builder(&self, architecture: &str) -> Option<&TensorRtRuntimeFile> {
        self.files
            .iter()
            .find(|file| file.architecture.as_deref() == Some(architecture))
    }

    /// Whether this NVIDIA driver version (such as `581.42`) is new enough.
    /// An unparseable version is given the benefit of the doubt.
    pub fn driver_supported(&self, driver_version: &str) -> bool {
        driver_version
            .split('.')
            .next()
            .and_then(|major| major.trim().parse::<u32>().ok())
            .is_none_or(|major| major >= self.minimum_driver_major)
    }

    /// What stops GPU OCR on this machine before any engine is built: a driver
    /// too old for the runtime, or runtime files not (fully) downloaded. Files
    /// are checked by size, not hash; the installer hashed them, and the
    /// broker hashes the pack's files again before it loads them.
    pub fn unmet_requirement(&self, install_root: &Path, gpu: &NvidiaGpuInfo) -> Option<String> {
        if !self.driver_supported(&gpu.driver_version) {
            return Some(format!(
                "NVIDIA driver {} is too old for TensorRT {} (CUDA {} needs driver {} or newer). Update the driver, then run Gideon Setup again.",
                gpu.driver_version,
                self.tensorrt_version,
                self.cuda_major,
                self.minimum_driver_major
            ));
        }
        let wanted: Vec<&TensorRtRuntimeFile> = match &gpu.compute_capability {
            Some(capability) => match self.files_for(std::slice::from_ref(capability)) {
                Ok(files) => files,
                Err(error) => return Some(error),
            },
            None => self
                .files
                .iter()
                .filter(|file| file.architecture.is_none())
                .collect(),
        };
        let present = |file: &&TensorRtRuntimeFile| {
            fs::metadata(install_root.join(&file.path)).is_ok_and(|meta| meta.len() == file.size)
        };
        let missing: Vec<&&TensorRtRuntimeFile> =
            wanted.iter().filter(|file| !present(file)).collect();
        let no_builder = gpu.compute_capability.is_none()
            && !self
                .files
                .iter()
                .filter(|file| file.architecture.is_some())
                .any(|file| present(&file));
        if missing.is_empty() && !no_builder {
            return None;
        }
        let megabytes =
            missing.iter().map(|file| file.compressed_size).sum::<u64>() / (1024 * 1024);
        Some(format!(
            "The GPU OCR runtime (NVIDIA TensorRT {}, about {megabytes} MB) is not downloaded yet. Run Gideon Setup again to download it.",
            self.tensorrt_version
        ))
    }
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit())
}

/// Pins the `parakeet-tdt-0.6b-v3` ONNX weights a download-edition install
/// fetches at install time rather than bundling inside the installer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeechRuntimeLock {
    /// Lock schema version (`1`).
    pub schema_version: u32,
    /// Installed model-pack identifier (for example `parakeet-tdt-0.6b-v3`).
    pub model_id: String,
    /// Immutable model revision pinned in `manifest.json`.
    pub revision: String,
    /// Pack directory relative to the install root (`models/parakeet-tdt-0.6b-v3`).
    pub pack: String,
    /// License identifier for the downloaded weights (`CC-BY-4.0`).
    pub license: String,
    /// Where the weights license is published.
    pub license_url: String,
    /// Every model weight file fetched by the installer.
    pub files: Vec<SpeechRuntimeFile>,
}

/// One pinned speech model file downloaded directly over HTTPS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeechRuntimeFile {
    /// Artifact role written into the pack's `manifest.json` (`encoder`, `decoder`, `joiner`).
    pub role: String,
    /// Direct HTTPS URL for the immutable file revision.
    pub url: String,
    /// Destination relative to the install root, with forward slashes.
    pub path: String,
    /// Exact size in bytes.
    pub size: u64,
    /// Lowercase SHA-256 of the file.
    pub sha256: String,
}

/// Pins the `siglip2-base-patch16-384` ONNX weights and tokenizer fetched at
/// install time rather than bundled inside the installer.
pub type VisualRuntimeLock = SpeechRuntimeLock;

/// One pinned visual-finder file downloaded directly over HTTPS.
pub type VisualRuntimeFile = SpeechRuntimeFile;

/// Pins the `speaker-turns` (`PyAnnote` + `WeSpeaker`) ONNX weights fetched at
/// install time rather than bundled inside the installer.
pub type DiarizationRuntimeLock = SpeechRuntimeLock;

/// One pinned speaker-diarization file downloaded directly over HTTPS.
pub type DiarizationRuntimeFile = SpeechRuntimeFile;

/// Pins the `acoustic-events` ONNX weights fetched at install time.
pub type AcousticRuntimeLock = SpeechRuntimeLock;

/// One pinned acoustic-event file downloaded directly over HTTPS.
pub type AcousticRuntimeFile = SpeechRuntimeFile;

/// Pins the `vlm-scene` quantized GGUF + mmproj weights fetched at install time.
pub type CaptionRuntimeLock = SpeechRuntimeLock;

/// One pinned VLM scene-caption file downloaded directly over HTTPS.
pub type CaptionRuntimeFile = SpeechRuntimeFile;

impl SpeechRuntimeLock {
    /// Reads and validates a named lock file beside an installation; `Ok(None)`
    /// when the installation bundles its weights or has no lock.
    pub fn read_file(
        install_root: &Path,
        filename: &str,
    ) -> std::result::Result<Option<Self>, String> {
        let path = install_root.join(filename);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("reading {}: {error}", path.display())),
        };
        let lock: Self = serde_json::from_slice(&bytes)
            .map_err(|error| format!("parsing {}: {error}", path.display()))?;
        lock.validate()?;
        Ok(Some(lock))
    }

    /// Reads and validates `speech-runtime-lock.json` beside an installation;
    /// `Ok(None)` when the installation bundles its speech weights or has none.
    pub fn read(install_root: &Path) -> std::result::Result<Option<Self>, String> {
        Self::read_file(install_root, SPEECH_RUNTIME_LOCK_FILENAME)
    }

    /// Reads and validates `visual-runtime-lock.json` beside an installation;
    /// `Ok(None)` when the installation bundles its visual weights or has none.
    pub fn read_visual(install_root: &Path) -> std::result::Result<Option<Self>, String> {
        Self::read_file(install_root, VISUAL_RUNTIME_LOCK_FILENAME)
    }

    /// Reads and validates `diarization-runtime-lock.json` beside an installation;
    /// `Ok(None)` when the installation bundles its diarization weights or has none.
    pub fn read_diarization(install_root: &Path) -> std::result::Result<Option<Self>, String> {
        Self::read_file(install_root, DIARIZATION_RUNTIME_LOCK_FILENAME)
    }

    /// Reads and validates `acoustic-runtime-lock.json` beside an installation;
    /// `Ok(None)` when the installation bundles its acoustic weights or has none.
    pub fn read_acoustic(install_root: &Path) -> std::result::Result<Option<Self>, String> {
        Self::read_file(install_root, ACOUSTIC_RUNTIME_LOCK_FILENAME)
    }

    /// Reads and validates `caption-runtime-lock.json` beside an installation;
    /// `Ok(None)` when the installation bundles its VLM caption weights or has none.
    pub fn read_caption(install_root: &Path) -> std::result::Result<Option<Self>, String> {
        Self::read_file(install_root, CAPTION_RUNTIME_LOCK_FILENAME)
    }

    /// Rejects any lock that could write outside the install root or lacks valid hashes.
    pub fn validate(&self) -> std::result::Result<(), String> {
        if self.schema_version != 1 {
            return Err(format!(
                "Speech runtime lock uses schema {}, expected 1",
                self.schema_version
            ));
        }
        if self.model_id.trim().is_empty()
            || self.revision.trim().is_empty()
            || self.pack.trim().is_empty()
            || self.files.is_empty()
        {
            return Err(
                "Speech runtime lock is missing required model metadata or files".to_owned(),
            );
        }
        for file in &self.files {
            let path = Path::new(&file.path);
            let escapes = path.is_absolute()
                || path
                    .components()
                    .any(|component| !matches!(component, std::path::Component::Normal(_)));
            if escapes
                || file.path.is_empty()
                || file.role.trim().is_empty()
                || !file.url.starts_with("https://")
                || !is_sha256(&file.sha256)
                || file.size == 0
            {
                return Err(format!(
                    "Speech runtime lock has an invalid entry for {}",
                    file.path
                ));
            }
        }
        Ok(())
    }

    /// Total download size across all pinned speech files, in bytes.
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }

    /// Returns `(missing_megabytes, diagnostic)` when any locked speech file is absent
    /// or has the wrong byte length.
    pub fn unmet_requirement(&self, install_root: &Path) -> Option<(u64, String)> {
        let missing_bytes: u64 = self
            .files
            .iter()
            .filter(|file| {
                !fs::metadata(install_root.join(&file.path))
                    .is_ok_and(|meta| meta.len() == file.size)
            })
            .map(|file| file.size)
            .sum();
        if missing_bytes == 0 {
            return None;
        }
        let megabytes = (missing_bytes / (1024 * 1024)).max(1);
        Some((
            megabytes,
            format!(
                "Speech model `{}` (~{megabytes} MB) is not downloaded yet. Run Gideon Setup to download it.",
                self.model_id
            ),
        ))
    }
}

/// Companion binaries and model packs discovered relative to the installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeLayout {
    /// Root directory of the installation (`%LOCALAPPDATA%\Programs\Gideon` or dev dir).
    pub install_root: PathBuf,
    /// `evidence-trt-broker` executable, when installed.
    pub broker_bin: Option<PathBuf>,
    /// `evidence-trt-lege-ocr-bridge` executable, when installed.
    pub bridge_bin: Option<PathBuf>,
    /// `lege-ocr` executable, when installed.
    pub lege_ocr_bin: Option<PathBuf>,
    /// `evidence-document` executable, when installed.
    pub document_adapter_bin: Option<PathBuf>,
    /// `evidence-audio` executable, when installed.
    pub audio_adapter_bin: Option<PathBuf>,
    /// `evidence-video` executable, when installed.
    pub video_adapter_bin: Option<PathBuf>,
    /// `ffmpeg` executable (packaged beside adapters or on `PATH`), when present.
    pub ffmpeg_bin: Option<PathBuf>,
    /// `ffprobe` executable (packaged beside adapters or on `PATH`), when present.
    pub ffprobe_bin: Option<PathBuf>,
    /// Directory containing checksummed model packs (`models/`).
    pub models_dir: Option<PathBuf>,
    /// Verified `(id, revision)` of the installed OCR pack, when present.
    pub ocr_model: Option<(String, String)>,
    /// Verified `(id, revision)` of the installed speech pack, when present.
    pub speech_model: Option<(String, String)>,
    /// Verified `(id, revision)` of the installed visual finder embedding pack, when present.
    pub embed_model: Option<(String, String)>,
    /// Verified `(id, revision)` of the installed speaker diarization pack, when present.
    pub diarize_model: Option<(String, String)>,
    /// Verified `(id, revision)` of the installed acoustic event pack, when present.
    pub acoustic_model: Option<(String, String)>,
    /// Verified `(id, revision)` of the installed VLM scene caption pack, when present.
    pub caption_model: Option<(String, String)>,
    /// The `TensorRT` runtime pin of a download-edition install, whose files
    /// arrive from NVIDIA at install time; `None` when the runtime is shipped.
    pub tensorrt_runtime_lock: Option<TensorRtRuntimeLock>,
    /// The speech weights pin of a download-edition install; `None` when
    /// speech weights are bundled or absent.
    pub speech_runtime_lock: Option<SpeechRuntimeLock>,
    /// The visual finder weights pin of a download-edition install; `None` when
    /// visual weights are bundled or absent.
    pub visual_runtime_lock: Option<VisualRuntimeLock>,
    /// The speaker diarization weights pin of a download-edition install; `None`
    /// when diarization weights are bundled or absent.
    pub diarization_runtime_lock: Option<DiarizationRuntimeLock>,
    /// The acoustic event weights pin of a download-edition install; `None`
    /// when acoustic weights are bundled or absent.
    pub acoustic_runtime_lock: Option<AcousticRuntimeLock>,
    /// The VLM scene caption weights pin of a download-edition install; `None`
    /// when VLM caption weights are bundled or absent.
    pub caption_runtime_lock: Option<CaptionRuntimeLock>,
}

/// Persisted result of the most recent `evidence-trt-broker doctor` run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrSetupRecord {
    /// Whether `evidence-trt-broker doctor` compiled and probed the OCR pack successfully.
    pub verified: bool,
    /// Model identifier verified.
    pub ocr_model: String,
    /// Immutable model revision verified.
    pub ocr_revision: String,
    /// GPU name present when verified.
    pub gpu_name: String,
    /// NVIDIA driver version present when verified.
    pub driver_version: String,
    /// Canonical or normalized install root (TRT cache keys depend on ONNX path).
    pub install_root: PathBuf,
    /// Unix timestamp in seconds when this record was written.
    pub updated_at_epoch_secs: u64,
    /// Exact diagnostic when verification failed.
    #[serde(default)]
    pub last_error: Option<String>,
}

/// Resolved execution profile needed to queue brokered GPU document OCR jobs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentOcrProfile {
    /// Packaged `lege-ocr` CLI path.
    pub lege_ocr: PathBuf,
    /// Packaged `evidence-trt-lege-ocr-bridge` path.
    pub broker_bridge: PathBuf,
    /// Broker endpoint name.
    pub broker_endpoint: String,
    /// Installed OCR model identifier.
    pub model_id: String,
    /// Immutable OCR model revision.
    pub model_revision: String,
    /// Durable parent directory for intake job artifacts.
    pub artifacts_root: PathBuf,
}

/// Resolved execution profile needed to queue brokered audio transcription jobs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioIntakeProfile {
    /// Broker endpoint name.
    pub broker_endpoint: String,
    /// Installed speech model identifier.
    pub model_id: String,
    /// Immutable speech model revision.
    pub model_revision: String,
    /// Durable parent directory for intake job artifacts.
    pub artifacts_root: PathBuf,
    /// Whether `ffmpeg` is available for non-WAV compressed audio containers.
    pub ffmpeg_available: bool,
}

/// Resolved execution profile needed to queue Tier-1 video intake jobs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoIntakeProfile {
    /// Broker endpoint name.
    pub broker_endpoint: String,
    /// Optional clock OCR `(model_id, revision)` when GPU OCR is ready.
    pub ocr: Option<(String, String)>,
    /// Optional soundtrack speech `(model_id, revision)` when speech is ready.
    pub speech: Option<(String, String)>,
    /// Durable parent directory for intake job artifacts.
    pub artifacts_root: PathBuf,
}

/// Combined adapter execution profiles available on this host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IntakeProfiles {
    /// Document OCR profile when GPU OCR is compiled and ready.
    pub document_ocr: Option<DocumentOcrProfile>,
    /// Audio transcription profile when the speech pack is ready.
    pub audio: Option<AudioIntakeProfile>,
    /// Video Tier-1 profile when `ffmpeg` and `ffprobe` are available.
    pub video: Option<VideoIntakeProfile>,
}

/// Resolved execution profile needed to queue additive visual finder indexing
/// and run interactive text-to-frame visual queries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualIntakeProfile {
    /// Broker endpoint name.
    pub broker_endpoint: String,
    /// Installed visual embedding model identifier (`siglip2-base-patch16-384`).
    pub model_id: String,
    /// Immutable visual embedding model revision.
    pub model_revision: String,
    /// Durable parent directory for intake job artifacts.
    pub artifacts_root: PathBuf,
}

/// Operator-facing readiness state for the native visual finder (`siglip2-base-patch16-384`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VisualReadiness {
    /// Visual embed worker and verified ONNX weights are ready.
    Ready {
        /// Installed visual model identifier.
        model_id: String,
        /// Immutable model revision.
        revision: String,
    },
    /// Visual pack is installed, but its locked weights are not downloaded yet.
    NeedsRuntime {
        /// Model identifier pending download.
        model_id: String,
        /// Missing download size in megabytes.
        megabytes: u64,
        /// Operator-facing explanation.
        reason: String,
    },
    /// Visual finder pack or broker is not installed.
    NotInstalled,
}

/// Resolved execution profile needed to queue additive anonymous speaker
/// diarization (`SPEAKER_nn` turns aligned onto transcripts).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiarizationIntakeProfile {
    /// Broker endpoint name.
    pub broker_endpoint: String,
    /// Installed diarization model identifier (`speaker-turns`).
    pub model_id: String,
    /// Immutable diarization model revision.
    pub model_revision: String,
    /// Durable parent directory for intake job artifacts.
    pub artifacts_root: PathBuf,
}

/// Operator-facing readiness state for anonymous speaker diarization (`speaker-turns`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiarizationReadiness {
    /// Diarization worker and verified ONNX weights are ready on CPU.
    Ready {
        /// Installed diarization model identifier.
        model_id: String,
        /// Immutable model revision.
        revision: String,
    },
    /// Diarization pack is installed, but its locked weights are not downloaded yet.
    NeedsRuntime {
        /// Model identifier pending download.
        model_id: String,
        /// Missing download size in megabytes.
        megabytes: u64,
        /// Operator-facing explanation.
        reason: String,
    },
    /// Diarization pack or broker is not installed.
    NotInstalled,
}

/// Resolved execution profile needed to queue full-frame scene-text OCR over
/// retained Tier 1 stills (reusing the installed `turbo-ocr` broker pack).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneOcrIntakeProfile {
    /// Broker endpoint name.
    pub broker_endpoint: String,
    /// Installed OCR model identifier (`turbo-ocr`).
    pub model_id: String,
    /// Immutable OCR model revision.
    pub model_revision: String,
    /// Durable parent directory for intake job artifacts.
    pub artifacts_root: PathBuf,
}

/// Resolved execution profile needed to queue additive non-speech acoustic event tagging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcousticIntakeProfile {
    /// Broker endpoint name.
    pub broker_endpoint: String,
    /// Installed acoustic model identifier (`acoustic-events`).
    pub model_id: String,
    /// Immutable acoustic model revision.
    pub model_revision: String,
    /// Durable parent directory for intake job artifacts.
    pub artifacts_root: PathBuf,
}

/// Operator-facing readiness state for non-speech acoustic event tagging (`acoustic-events`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcousticReadiness {
    /// Acoustic event worker and verified ONNX weights are ready on CPU.
    Ready {
        /// Installed acoustic model identifier.
        model_id: String,
        /// Immutable model revision.
        revision: String,
    },
    /// Acoustic pack is installed, but its locked weights are not downloaded yet.
    NeedsRuntime {
        /// Model identifier pending download.
        model_id: String,
        /// Missing download size in megabytes.
        megabytes: u64,
        /// Operator-facing explanation.
        reason: String,
    },
    /// Acoustic pack or broker is not installed.
    NotInstalled,
}

/// Resolved execution profile needed to queue additive bounded VLM scene skim captioning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptionIntakeProfile {
    /// Broker endpoint name.
    pub broker_endpoint: String,
    /// Installed VLM caption model identifier (`vlm-scene`).
    pub model_id: String,
    /// Immutable VLM caption model revision.
    pub model_revision: String,
    /// Durable parent directory for intake job artifacts.
    pub artifacts_root: PathBuf,
}

/// Operator-facing readiness state for bounded VLM scene skim captioning (`vlm-scene`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptionReadiness {
    /// VLM caption worker and verified GGUF + mmproj weights are ready.
    Ready {
        /// Installed VLM caption model identifier.
        model_id: String,
        /// Immutable model revision.
        revision: String,
    },
    /// VLM caption pack is installed, but its locked weights are not downloaded yet.
    NeedsRuntime {
        /// Model identifier pending download.
        model_id: String,
        /// Missing download size in megabytes.
        megabytes: u64,
        /// Operator-facing explanation.
        reason: String,
    },
    /// VLM caption pack or broker is not installed.
    NotInstalled,
}

/// Operator-facing readiness state for native CPU speech transcription.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeechReadiness {
    /// Speech worker and verified model weights are ready on CPU.
    Ready {
        /// Installed speech model identifier.
        model_id: String,
        /// Immutable model revision.
        revision: String,
    },
    /// Speech pack is installed, but its locked model weights are not downloaded yet.
    NeedsRuntime {
        /// Model identifier pending download.
        model_id: String,
        /// Missing download size in megabytes.
        megabytes: u64,
        /// Operator-facing explanation.
        reason: String,
    },
    /// Speech pack or broker is not installed.
    NotInstalled,
}

/// Operator-facing readiness state for GPU `TensorRT` OCR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OcrReadiness {
    /// `TensorRT` engines have been compiled and verified for the current GPU, driver, and path.
    Ready {
        /// Active GPU name.
        gpu: String,
        /// Active NVIDIA driver version.
        driver: String,
    },
    /// GPU and OCR pack are present, but `TensorRT` engines have not been compiled for this setup yet.
    NeedsCompile {
        /// Active GPU name.
        gpu: String,
        /// Active NVIDIA driver version.
        driver: String,
        /// Why compilation is required (first run, driver update, moved install path, etc.).
        reason: String,
    },
    /// Last `TensorRT` compilation or CUDA probe failed with an explicit diagnostic.
    Failed {
        /// Active GPU name.
        gpu: String,
        /// Active NVIDIA driver version.
        driver: String,
        /// Last error line reported by the broker doctor.
        error: String,
    },
    /// The OCR pack is installed, but the `TensorRT` runtime it fetches from
    /// NVIDIA is not downloaded yet, or the driver is too old for it.
    NeedsRuntime {
        /// Active GPU name.
        gpu: String,
        /// Active NVIDIA driver version.
        driver: String,
        /// What is missing and how to get it.
        reason: String,
    },
    /// OCR pack is installed, but no NVIDIA GPU/driver was found via `nvidia-smi`.
    NoNvidiaGpu,
    /// CPU-only installation (no `TensorRT` OCR pack installed).
    CpuOnly,
}

/// Snapshot of local paths, GPU hardware, installed companions, and adapter readiness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardwareStatus {
    /// User case data directory (`%LOCALAPPDATA%\Gideon` on Windows).
    pub data_dir: PathBuf,
    /// Program installation directory.
    pub install_root: PathBuf,
    /// Detected NVIDIA GPU, when present.
    pub gpu: Option<NvidiaGpuInfo>,
    /// Discovered companion binaries and model packs.
    pub layout: RuntimeLayout,
    /// Evaluated GPU OCR readiness state.
    pub readiness: OcrReadiness,
    /// Evaluated native CPU speech readiness state.
    pub speech_readiness: SpeechReadiness,
    /// Evaluated visual finder readiness state (`siglip2-base-patch16-384`).
    pub visual_readiness: VisualReadiness,
    /// Evaluated anonymous speaker diarization readiness state (`speaker-turns`).
    pub diarization_readiness: DiarizationReadiness,
    /// Evaluated non-speech acoustic event readiness state (`acoustic-events`).
    pub acoustic_readiness: AcousticReadiness,
    /// Evaluated bounded VLM scene caption readiness state (`vlm-scene`).
    pub caption_readiness: CaptionReadiness,
    /// Whether both `ffmpeg` and `ffprobe` are available for media decoding and video scenes.
    pub media_tools_ready: bool,
}

#[derive(Debug, Deserialize)]
struct MinimalPackManifest {
    id: String,
    revision: String,
}

/// Detects a self-contained dev installation root relative to `exe_path` by
/// looking for [`DEV_INSTALL_MARKER`] in the executable's directory, its
/// parent (`<dev-root>/bin/`), or its grandparent (`<dev-root>/app/bin/`).
fn dev_install_root_from_exe(exe_path: &Path) -> Option<PathBuf> {
    let exe_dir = exe_path.parent()?;
    if exe_dir.join(DEV_INSTALL_MARKER).is_file() {
        return Some(exe_dir.to_path_buf());
    }
    if exe_dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
        && let Some(parent) = exe_dir.parent()
    {
        if parent.join(DEV_INSTALL_MARKER).is_file() {
            return Some(parent.to_path_buf());
        }
        if let Some(grandparent) = parent.parent()
            && grandparent.join(DEV_INSTALL_MARKER).is_file()
        {
            return Some(grandparent.to_path_buf());
        }
    }
    None
}

fn dev_install_root() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("GIDEON_INSTALL_DIR") {
        let root = PathBuf::from(explicit);
        if !root.as_os_str().is_empty() {
            if root.join(DEV_INSTALL_MARKER).is_file() {
                return Some(root);
            }
            if let Some(parent) = root.parent()
                && parent.join(DEV_INSTALL_MARKER).is_file()
            {
                return Some(parent.to_path_buf());
            }
        }
    }
    let exe = std::env::current_exe().ok()?;
    dev_install_root_from_exe(&exe)
}

/// Returns `true` when running a `--features dev` build or from a dev install
/// root marked with [`DEV_INSTALL_MARKER`].
pub fn is_dev_runtime() -> bool {
    cfg!(feature = "dev") || dev_install_root().is_some()
}

/// Returns the active local inference broker endpoint: [`DEV_BROKER_ENDPOINT`]
/// for dev builds / dev installs and [`DEFAULT_BROKER_ENDPOINT`] otherwise.
pub fn default_broker_endpoint() -> &'static str {
    if is_dev_runtime() {
        DEV_BROKER_ENDPOINT
    } else {
        DEFAULT_BROKER_ENDPOINT
    }
}

/// Returns the user-writable case data directory for Gideon.
///
/// Precedence:
/// 1. `GIDEON_DATA_DIR` environment variable when set and non-empty.
/// 2. `<dev-root>/data` when launched from a dev installation marked with
///    [`DEV_INSTALL_MARKER`] (keeping binaries, models, and data in one folder).
/// 3. `%LOCALAPPDATA%\Gideon-Dev` (Windows), `~/Library/Application Support/Gideon-Dev`
///    (macOS), or `$XDG_DATA_HOME/gideon-dev` / `~/.local/share/gideon-dev` (Linux)
///    when compiled with `--features dev`.
/// 4. End-user default: `%LOCALAPPDATA%\Gideon` (Windows),
///    `~/Library/Application Support/Gideon` (macOS), or `$XDG_DATA_HOME/gideon`
///    / `~/.local/share/gideon` (Linux).
pub fn default_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("GIDEON_DATA_DIR") {
        let path = PathBuf::from(dir);
        if !path.as_os_str().is_empty() {
            return path;
        }
    }
    if let Some(root) = dev_install_root() {
        return root.join("data");
    }
    if let Some(root) = portable_install_root() {
        return root.join("data");
    }
    let product_dir = if cfg!(feature = "dev") {
        "Gideon-Dev"
    } else {
        "Gideon"
    };
    let unix_dir = if cfg!(feature = "dev") {
        "gideon-dev"
    } else {
        "gideon"
    };
    #[cfg(target_os = "windows")]
    {
        let _ = unix_dir;
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let path = PathBuf::from(local);
            if !path.as_os_str().is_empty() {
                return path.join(product_dir);
            }
        }
        PathBuf::from(".")
    }
    #[cfg(target_os = "macos")]
    {
        let _ = unix_dir;
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join(product_dir);
        }
        PathBuf::from(".")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = product_dir;
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
            let path = PathBuf::from(xdg);
            if !path.as_os_str().is_empty() {
                return path.join(unix_dir);
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join(unix_dir);
        }
        PathBuf::from(".")
    }
}

/// Returns the portable directory root when Gideon runs in portable mode
/// (`GIDEON_PORTABLE=1`/`true` or a `.portable` marker file beside the executable).
#[must_use]
pub fn portable_install_root() -> Option<PathBuf> {
    let env_portable = std::env::var("GIDEON_PORTABLE")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    if env_portable || exe_dir.join(".portable").is_file() {
        Some(exe_dir)
    } else {
        None
    }
}

/// Returns whether this process is running in portable mode.
#[must_use]
pub fn is_portable_runtime() -> bool {
    portable_install_root().is_some()
}

/// Default database path for `gideon-desktop` when launched without a CLI argument.
///
/// On Windows, in dev/portable mode (`--features dev`, `.gideon-dev`, or `.portable`), or
/// whenever `GIDEON_DATA_DIR` is set, stores `evidence.sqlite` inside
/// [`default_data_dir`] so upgrades and uninstalls never touch case databases.
/// On Linux/macOS outside dev/portable mode and without `GIDEON_DATA_DIR`, preserves the
/// current-directory convention used by terminal launches and desktop launchers.
pub fn default_desktop_database_path() -> PathBuf {
    if std::env::var_os("GIDEON_DATA_DIR").is_some_and(|v| !v.is_empty())
        || is_dev_runtime()
        || is_portable_runtime()
    {
        return default_data_dir().join("evidence.sqlite");
    }
    #[cfg(target_os = "windows")]
    {
        default_data_dir().join("evidence.sqlite")
    }
    #[cfg(not(target_os = "windows"))]
    {
        PathBuf::from("evidence.sqlite")
    }
}

/// Ensures the parent directory exists and initializes both `evidence.sqlite`
/// and the sibling `office.sqlite` without touching existing data.
pub fn ensure_databases_initialized(database: &Path) -> crate::Result<()> {
    if let Some(parent) = database.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let _store = crate::Store::open(database)?;
    let office_path = crate::OfficeDesk::beside(database);
    let _office = crate::OfficeDesk::open(&office_path)
        .map_err(|error| crate::Error::InvalidIntake(format!("office database init: {error}")))?;
    Ok(())
}

/// Durable directory root for intake job artifacts beside `database`.
pub fn intake_artifacts_root(database: &Path) -> PathBuf {
    database
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(
            || PathBuf::from("intake-artifacts"),
            |p| p.join("intake-artifacts"),
        )
}

/// Computes a conservative VRAM budget in bytes from total GPU memory in MiB.
pub fn recommended_vram_budget(total_vram_mib: u64) -> u64 {
    let total_bytes = total_vram_mib.saturating_mul(1024 * 1024);
    let three_quarters = total_bytes.saturating_mul(3) / 4;
    if total_vram_mib >= 2_560 {
        three_quarters.max(MIN_OCR_VRAM_BUDGET).min(total_bytes)
    } else {
        three_quarters.max(512 * 1024 * 1024).min(total_bytes)
    }
}

/// Probes the local host for an NVIDIA GPU using `nvidia-smi`.
///
/// Returns `None` when no NVIDIA driver/GPU is present or `nvidia-smi` fails.
/// Does not require the CUDA Toolkit to be installed.
pub fn probe_nvidia_gpu() -> Option<NvidiaGpuInfo> {
    let mut candidates = vec![PathBuf::from("nvidia-smi")];
    #[cfg(target_os = "windows")]
    {
        candidates.push(PathBuf::from(r"C:\Windows\System32\nvidia-smi.exe"));
        candidates.push(PathBuf::from(
            r"C:\Program Files\NVIDIA Corporation\NVSMI\nvidia-smi.exe",
        ));
    }
    for candidate in candidates {
        let mut command = Command::new(&candidate);
        command
            .args([
                "--query-gpu=name,memory.total,driver_version",
                "--format=csv,noheader,nounits",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        hide_console_window(&mut command);
        let Ok(output) = command.output() else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        if let Some(mut info) = parse_nvidia_smi_csv(&stdout) {
            info.compute_capability = query_compute_capability(&candidate);
            return Some(info);
        }
    }
    None
}

/// Asked separately from the main query: drivers older than `compute_cap`
/// (about 2022) reject the whole query, and the GPU must still be found.
fn query_compute_capability(nvidia_smi: &Path) -> Option<String> {
    let mut command = Command::new(nvidia_smi);
    command
        .args(["--query-gpu=compute_cap", "--format=csv,noheader"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    hide_console_window(&mut command);
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let first = String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()?
        .trim()
        .to_owned();
    let valid = !first.is_empty() && first.chars().all(|c| c.is_ascii_digit() || c == '.');
    valid.then_some(first)
}

/// Parses one line of `nvidia-smi --query-gpu=name,memory.total,driver_version --format=csv,noheader,nounits`.
pub fn parse_nvidia_smi_csv(output: &str) -> Option<NvidiaGpuInfo> {
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split(',').map(str::trim).collect();
        if parts.len() < 3 {
            continue;
        }
        let name = parts[0];
        let vram_mib: u64 = parts[1].parse().ok()?;
        let driver = parts[2];
        if name.is_empty() || vram_mib == 0 || driver.is_empty() {
            continue;
        }
        return Some(NvidiaGpuInfo {
            name: name.to_owned(),
            total_vram_mib: vram_mib,
            driver_version: driver.to_owned(),
            compute_capability: None,
        });
    }
    None
}

impl RuntimeLayout {
    /// Discovers companion binaries and model packs relative to the current executable
    /// (or `GIDEON_INSTALL_DIR` when explicitly set).
    pub fn discover() -> Self {
        if let Some(explicit) = std::env::var_os("GIDEON_INSTALL_DIR") {
            let root = PathBuf::from(explicit);
            if !root.as_os_str().is_empty() {
                return Self::discover_from(&root);
            }
        }
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        // Packaged layout places executables in `<install_root>/bin/`.
        if exe_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
            && let Some(parent) = exe_dir.parent()
            && (parent.join("models").is_dir()
                || parent.join(RUNTIME_CONFIG_FILENAME).is_file()
                || parent.join("package-manifest.json").is_file())
        {
            return Self::discover_from(parent);
        }
        Self::discover_from(&exe_dir)
    }

    /// Discovers companion binaries and model packs beneath `install_root`.
    pub fn discover_from(install_root: &Path) -> Self {
        let normalized_root = install_root
            .canonicalize()
            .unwrap_or_else(|_| install_root.to_path_buf());
        let bin_dir = normalized_root.join("bin");
        let search_dirs = [bin_dir.as_path(), normalized_root.as_path()];

        let broker_bin = find_exe(&search_dirs, "evidence-trt-broker");
        let bridge_bin = find_exe(&search_dirs, "evidence-trt-lege-ocr-bridge");
        let document_adapter_bin = find_exe(&search_dirs, "evidence-document");
        let audio_adapter_bin = find_exe(&search_dirs, "evidence-audio");
        let video_adapter_bin = find_exe(&search_dirs, "evidence-video");
        let ffmpeg_bin = find_exe(&search_dirs, "ffmpeg").or_else(|| find_exe_on_path("ffmpeg"));
        let ffprobe_bin = find_exe(&search_dirs, "ffprobe").or_else(|| find_exe_on_path("ffprobe"));
        let lege_ocr_bin = find_exe(&search_dirs, "lege-ocr").or_else(|| {
            let lege_dir = normalized_root.join("lege-ocr");
            find_exe(&[lege_dir.as_path()], "lege-ocr")
        });

        let models_dir = [normalized_root.join("models")]
            .into_iter()
            .find(|dir| dir.is_dir());

        let ocr_model = models_dir
            .as_deref()
            .and_then(|dir| read_pack_identity(dir, DEFAULT_OCR_MODEL_ID))
            .or_else(|| {
                read_runtime_config_file(&normalized_root.join(RUNTIME_CONFIG_FILENAME))
                    .map(|cfg| (cfg.ocr_model, cfg.ocr_revision))
            });
        let speech_model = models_dir
            .as_deref()
            .and_then(|dir| read_pack_identity(dir, DEFAULT_SPEECH_MODEL_ID));
        let embed_model = models_dir
            .as_deref()
            .and_then(|dir| read_pack_identity(dir, DEFAULT_EMBED_MODEL_ID));
        let diarize_model = models_dir
            .as_deref()
            .and_then(|dir| read_pack_identity(dir, DEFAULT_DIARIZATION_MODEL_ID));
        let acoustic_model = models_dir
            .as_deref()
            .and_then(|dir| read_pack_identity(dir, DEFAULT_ACOUSTIC_MODEL_ID));
        let caption_model = models_dir
            .as_deref()
            .and_then(|dir| read_pack_identity(dir, DEFAULT_CAPTION_MODEL_ID));

        // An unreadable lock is treated as absent here; the installer, which
        // acts on it, reports the error.
        let tensorrt_runtime_lock = TensorRtRuntimeLock::read(&normalized_root).ok().flatten();
        let speech_runtime_lock = SpeechRuntimeLock::read(&normalized_root).ok().flatten();
        let visual_runtime_lock = SpeechRuntimeLock::read_visual(&normalized_root)
            .ok()
            .flatten();
        let diarization_runtime_lock = SpeechRuntimeLock::read_diarization(&normalized_root)
            .ok()
            .flatten();
        let acoustic_runtime_lock = SpeechRuntimeLock::read_acoustic(&normalized_root)
            .ok()
            .flatten();
        let caption_runtime_lock = SpeechRuntimeLock::read_caption(&normalized_root)
            .ok()
            .flatten();

        Self {
            install_root: normalized_root,
            broker_bin,
            bridge_bin,
            lege_ocr_bin,
            document_adapter_bin,
            audio_adapter_bin,
            video_adapter_bin,
            ffmpeg_bin,
            ffprobe_bin,
            models_dir,
            ocr_model,
            speech_model,
            embed_model,
            diarize_model,
            acoustic_model,
            caption_model,
            tensorrt_runtime_lock,
            speech_runtime_lock,
            visual_runtime_lock,
            diarization_runtime_lock,
            acoustic_runtime_lock,
            caption_runtime_lock,
        }
    }

    /// Whether the `TensorRT` OCR broker, bridge, Lege CLI, and `turbo-ocr` pack are all present.
    pub fn has_ocr_payload(&self) -> bool {
        self.broker_bin.is_some()
            && self.bridge_bin.is_some()
            && self.lege_ocr_bin.is_some()
            && self.models_dir.is_some()
            && self.ocr_model.is_some()
    }

    /// Whether the inference broker and native CPU speech pack are installed.
    pub fn has_speech_payload(&self) -> bool {
        self.broker_bin.is_some() && self.models_dir.is_some() && self.speech_model.is_some()
    }

    /// Whether the inference broker and visual finder embedding pack are installed.
    pub fn has_visual_payload(&self) -> bool {
        self.broker_bin.is_some() && self.models_dir.is_some() && self.embed_model.is_some()
    }

    /// Whether the inference broker and speaker diarization pack are installed.
    pub fn has_diarization_payload(&self) -> bool {
        self.broker_bin.is_some() && self.models_dir.is_some() && self.diarize_model.is_some()
    }

    /// Whether the inference broker and acoustic event pack are installed.
    pub fn has_acoustic_payload(&self) -> bool {
        self.broker_bin.is_some() && self.models_dir.is_some() && self.acoustic_model.is_some()
    }

    /// Whether the inference broker and VLM scene caption pack are installed.
    pub fn has_caption_payload(&self) -> bool {
        self.broker_bin.is_some() && self.models_dir.is_some() && self.caption_model.is_some()
    }

    /// Whether both `ffmpeg` and `ffprobe` are discoverable.
    pub fn has_media_tools(&self) -> bool {
        self.ffmpeg_bin.is_some() && self.ffprobe_bin.is_some()
    }
}

impl HardwareStatus {
    /// Inspects the current installation, GPU hardware, and persisted OCR setup record.
    pub fn detect(data_dir: &Path) -> Self {
        let layout = RuntimeLayout::discover();
        Self::detect_with_layout(layout, data_dir, probe_nvidia_gpu())
    }

    /// Inspects an explicit installation root and data directory (useful for installers and tests).
    pub fn detect_in(install_root: &Path, data_dir: &Path) -> Self {
        let layout = RuntimeLayout::discover_from(install_root);
        Self::detect_with_layout(layout, data_dir, probe_nvidia_gpu())
    }

    /// Evaluates readiness from an explicit layout, data directory, and GPU probe result.
    pub fn detect_with_layout(
        layout: RuntimeLayout,
        data_dir: &Path,
        gpu: Option<NvidiaGpuInfo>,
    ) -> Self {
        let readiness = evaluate_readiness(&layout, data_dir, gpu.as_ref());
        let speech_readiness = evaluate_speech_readiness(&layout);
        let visual_readiness = evaluate_visual_readiness(&layout);
        let diarization_readiness = evaluate_diarization_readiness(&layout);
        let acoustic_readiness = evaluate_acoustic_readiness(&layout);
        let caption_readiness = evaluate_caption_readiness(&layout);
        let media_tools_ready = layout.has_media_tools();
        Self {
            data_dir: data_dir.to_path_buf(),
            install_root: layout.install_root.clone(),
            gpu,
            layout,
            readiness,
            speech_readiness,
            visual_readiness,
            diarization_readiness,
            acoustic_readiness,
            caption_readiness,
            media_tools_ready,
        }
    }

    /// Returns a resolved [`SceneOcrIntakeProfile`] when GPU OCR (`turbo-ocr`) is ready.
    pub fn scene_ocr_intake_profile(&self, database: &Path) -> Option<SceneOcrIntakeProfile> {
        if !matches!(self.readiness, OcrReadiness::Ready { .. }) {
            return None;
        }
        let (model_id, model_revision) = self.layout.ocr_model.clone()?;
        Some(SceneOcrIntakeProfile {
            broker_endpoint: default_broker_endpoint().to_owned(),
            model_id,
            model_revision,
            artifacts_root: intake_artifacts_root(database),
        })
    }

    /// Returns a resolved [`AcousticIntakeProfile`] when the acoustic event pack is ready.
    pub fn acoustic_intake_profile(&self, database: &Path) -> Option<AcousticIntakeProfile> {
        let AcousticReadiness::Ready { model_id, revision } = &self.acoustic_readiness else {
            return None;
        };
        Some(AcousticIntakeProfile {
            broker_endpoint: default_broker_endpoint().to_owned(),
            model_id: model_id.clone(),
            model_revision: revision.clone(),
            artifacts_root: intake_artifacts_root(database),
        })
    }

    /// Returns a resolved [`CaptionIntakeProfile`] when the VLM scene caption pack is ready.
    pub fn caption_intake_profile(&self, database: &Path) -> Option<CaptionIntakeProfile> {
        let CaptionReadiness::Ready { model_id, revision } = &self.caption_readiness else {
            return None;
        };
        Some(CaptionIntakeProfile {
            broker_endpoint: default_broker_endpoint().to_owned(),
            model_id: model_id.clone(),
            model_revision: revision.clone(),
            artifacts_root: intake_artifacts_root(database),
        })
    }

    /// Returns a resolved [`VisualIntakeProfile`] when the visual finder pack is ready.
    pub fn visual_intake_profile(&self, database: &Path) -> Option<VisualIntakeProfile> {
        let VisualReadiness::Ready { model_id, revision } = &self.visual_readiness else {
            return None;
        };
        Some(VisualIntakeProfile {
            broker_endpoint: default_broker_endpoint().to_owned(),
            model_id: model_id.clone(),
            model_revision: revision.clone(),
            artifacts_root: intake_artifacts_root(database),
        })
    }

    /// Returns a resolved [`DiarizationIntakeProfile`] when the speaker diarization pack is ready.
    pub fn diarization_intake_profile(&self, database: &Path) -> Option<DiarizationIntakeProfile> {
        let DiarizationReadiness::Ready { model_id, revision } = &self.diarization_readiness else {
            return None;
        };
        Some(DiarizationIntakeProfile {
            broker_endpoint: default_broker_endpoint().to_owned(),
            model_id: model_id.clone(),
            model_revision: revision.clone(),
            artifacts_root: intake_artifacts_root(database),
        })
    }

    /// Returns a fully resolved [`DocumentOcrProfile`] when GPU OCR is compiled and ready.
    pub fn document_ocr_profile(&self, database: &Path) -> Option<DocumentOcrProfile> {
        if !matches!(self.readiness, OcrReadiness::Ready { .. }) {
            return None;
        }
        let lege_ocr = self.layout.lege_ocr_bin.clone()?;
        let broker_bridge = self.layout.bridge_bin.clone()?;
        let (model_id, model_revision) = self.layout.ocr_model.clone()?;
        Some(DocumentOcrProfile {
            lege_ocr,
            broker_bridge,
            broker_endpoint: default_broker_endpoint().to_owned(),
            model_id,
            model_revision,
            artifacts_root: intake_artifacts_root(database),
        })
    }

    /// Returns a fully resolved [`AudioIntakeProfile`] when the native speech pack is ready.
    pub fn audio_intake_profile(&self, database: &Path) -> Option<AudioIntakeProfile> {
        let SpeechReadiness::Ready { model_id, revision } = &self.speech_readiness else {
            return None;
        };
        Some(AudioIntakeProfile {
            broker_endpoint: default_broker_endpoint().to_owned(),
            model_id: model_id.clone(),
            model_revision: revision.clone(),
            artifacts_root: intake_artifacts_root(database),
            ffmpeg_available: self.layout.ffmpeg_bin.is_some(),
        })
    }

    /// Returns a fully resolved Tier-1 [`VideoIntakeProfile`] when `ffmpeg` and `ffprobe` are present.
    pub fn video_intake_profile(&self, database: &Path) -> Option<VideoIntakeProfile> {
        if !self.media_tools_ready {
            return None;
        }
        let ocr = matches!(self.readiness, OcrReadiness::Ready { .. })
            .then(|| self.layout.ocr_model.clone())
            .flatten();
        let speech = match &self.speech_readiness {
            SpeechReadiness::Ready { model_id, revision } => {
                Some((model_id.clone(), revision.clone()))
            }
            _ => None,
        };
        Some(VideoIntakeProfile {
            broker_endpoint: default_broker_endpoint().to_owned(),
            ocr,
            speech,
            artifacts_root: intake_artifacts_root(database),
        })
    }

    /// Returns all ready intake adapter profiles for `database`.
    pub fn intake_profiles(&self, database: &Path) -> IntakeProfiles {
        IntakeProfiles {
            document_ocr: self.document_ocr_profile(database),
            audio: self.audio_intake_profile(database),
            video: self.video_intake_profile(database),
        }
    }

    /// Builds a machine-specific [`RuntimeConfig`] for the detected GPU and OCR pack.
    pub fn build_runtime_config(&self) -> Option<RuntimeConfig> {
        let gpu = self.gpu.as_ref()?;
        let (ocr_model, ocr_revision) = self.layout.ocr_model.clone()?;
        let existing = read_runtime_config(&self.layout.install_root, &self.data_dir);
        Some(RuntimeConfig {
            schema_version: 1,
            vram_budget: recommended_vram_budget(gpu.total_vram_mib),
            gpu: gpu.name.clone(),
            tensorrt_version: existing.as_ref().map_or_else(
                || DEFAULT_TENSORRT_VERSION.to_owned(),
                |c| c.tensorrt_version.clone(),
            ),
            tensorrt_llm_version: existing.and_then(|c| c.tensorrt_llm_version),
            ocr_model,
            ocr_revision,
        })
    }
}

fn evaluate_visual_readiness(layout: &RuntimeLayout) -> VisualReadiness {
    if !layout.has_visual_payload() {
        return VisualReadiness::NotInstalled;
    }
    let Some((model_id, revision)) = &layout.embed_model else {
        return VisualReadiness::NotInstalled;
    };
    if let Some((megabytes, _)) = layout
        .visual_runtime_lock
        .as_ref()
        .and_then(|lock| lock.unmet_requirement(&layout.install_root))
    {
        return VisualReadiness::NeedsRuntime {
            model_id: model_id.clone(),
            megabytes,
            reason: format!(
                "Visual finder model `{model_id}` (~{megabytes} MB) is not downloaded yet. Run Gideon Setup to download it."
            ),
        };
    }
    VisualReadiness::Ready {
        model_id: model_id.clone(),
        revision: revision.clone(),
    }
}

fn evaluate_diarization_readiness(layout: &RuntimeLayout) -> DiarizationReadiness {
    if !layout.has_diarization_payload() {
        return DiarizationReadiness::NotInstalled;
    }
    let Some((model_id, revision)) = &layout.diarize_model else {
        return DiarizationReadiness::NotInstalled;
    };
    if let Some((megabytes, _)) = layout
        .diarization_runtime_lock
        .as_ref()
        .and_then(|lock| lock.unmet_requirement(&layout.install_root))
    {
        return DiarizationReadiness::NeedsRuntime {
            model_id: model_id.clone(),
            megabytes,
            reason: format!(
                "Speaker diarization model `{model_id}` (~{megabytes} MB) is not downloaded yet. Run Gideon Setup to download it."
            ),
        };
    }
    DiarizationReadiness::Ready {
        model_id: model_id.clone(),
        revision: revision.clone(),
    }
}

fn evaluate_acoustic_readiness(layout: &RuntimeLayout) -> AcousticReadiness {
    if !layout.has_acoustic_payload() {
        return AcousticReadiness::NotInstalled;
    }
    let Some((model_id, revision)) = &layout.acoustic_model else {
        return AcousticReadiness::NotInstalled;
    };
    if let Some((megabytes, _)) = layout
        .acoustic_runtime_lock
        .as_ref()
        .and_then(|lock| lock.unmet_requirement(&layout.install_root))
    {
        return AcousticReadiness::NeedsRuntime {
            model_id: model_id.clone(),
            megabytes,
            reason: format!(
                "Acoustic event model `{model_id}` (~{megabytes} MB) is not downloaded yet. Run Gideon Setup to download it."
            ),
        };
    }
    AcousticReadiness::Ready {
        model_id: model_id.clone(),
        revision: revision.clone(),
    }
}

fn evaluate_caption_readiness(layout: &RuntimeLayout) -> CaptionReadiness {
    if !layout.has_caption_payload() {
        return CaptionReadiness::NotInstalled;
    }
    let Some((model_id, revision)) = &layout.caption_model else {
        return CaptionReadiness::NotInstalled;
    };
    if let Some((megabytes, _)) = layout
        .caption_runtime_lock
        .as_ref()
        .and_then(|lock| lock.unmet_requirement(&layout.install_root))
    {
        return CaptionReadiness::NeedsRuntime {
            model_id: model_id.clone(),
            megabytes,
            reason: format!(
                "VLM scene caption model `{model_id}` (~{megabytes} MB) is not downloaded yet. Run Gideon Setup to download it."
            ),
        };
    }
    CaptionReadiness::Ready {
        model_id: model_id.clone(),
        revision: revision.clone(),
    }
}

fn evaluate_speech_readiness(layout: &RuntimeLayout) -> SpeechReadiness {
    if !layout.has_speech_payload() {
        return SpeechReadiness::NotInstalled;
    }
    let Some((model_id, revision)) = &layout.speech_model else {
        return SpeechReadiness::NotInstalled;
    };
    if let Some((megabytes, reason)) = layout
        .speech_runtime_lock
        .as_ref()
        .and_then(|lock| lock.unmet_requirement(&layout.install_root))
    {
        return SpeechReadiness::NeedsRuntime {
            model_id: model_id.clone(),
            megabytes,
            reason,
        };
    }
    SpeechReadiness::Ready {
        model_id: model_id.clone(),
        revision: revision.clone(),
    }
}

fn evaluate_readiness(
    layout: &RuntimeLayout,
    data_dir: &Path,
    gpu: Option<&NvidiaGpuInfo>,
) -> OcrReadiness {
    if !layout.has_ocr_payload() {
        return OcrReadiness::CpuOnly;
    }
    let Some(gpu) = gpu else {
        return OcrReadiness::NoNvidiaGpu;
    };
    if let Some(reason) = layout
        .tensorrt_runtime_lock
        .as_ref()
        .and_then(|lock| lock.unmet_requirement(&layout.install_root, gpu))
    {
        return OcrReadiness::NeedsRuntime {
            gpu: gpu.name.clone(),
            driver: gpu.driver_version.clone(),
            reason,
        };
    }
    let Some((ocr_model, ocr_revision)) = &layout.ocr_model else {
        return OcrReadiness::CpuOnly;
    };
    let Some(record) = read_setup_record(data_dir) else {
        return OcrReadiness::NeedsCompile {
            gpu: gpu.name.clone(),
            driver: gpu.driver_version.clone(),
            reason: "TensorRT OCR engines have not been compiled on this PC yet.".to_owned(),
        };
    };
    if !record.verified {
        return OcrReadiness::Failed {
            gpu: gpu.name.clone(),
            driver: gpu.driver_version.clone(),
            error: record
                .last_error
                .unwrap_or_else(|| "Previous TensorRT OCR check failed.".to_owned()),
        };
    }
    let current_root = normalize_path_for_compare(&layout.install_root);
    let recorded_root = normalize_path_for_compare(&record.install_root);
    if record.ocr_model != *ocr_model || record.ocr_revision != *ocr_revision {
        return OcrReadiness::NeedsCompile {
            gpu: gpu.name.clone(),
            driver: gpu.driver_version.clone(),
            reason: "OCR model pack changed since last compilation.".to_owned(),
        };
    }
    if record.gpu_name != gpu.name || record.driver_version != gpu.driver_version {
        return OcrReadiness::NeedsCompile {
            gpu: gpu.name.clone(),
            driver: gpu.driver_version.clone(),
            reason: format!(
                "GPU or NVIDIA driver changed ({} / {} -> {} / {}).",
                record.gpu_name, record.driver_version, gpu.name, gpu.driver_version
            ),
        };
    }
    if current_root != recorded_root {
        return OcrReadiness::NeedsCompile {
            gpu: gpu.name.clone(),
            driver: gpu.driver_version.clone(),
            reason: "Install path changed since last TensorRT compilation.".to_owned(),
        };
    }
    OcrReadiness::Ready {
        gpu: gpu.name.clone(),
        driver: gpu.driver_version.clone(),
    }
}

/// Reads the persisted OCR setup record from `data_dir`, if present.
pub fn read_setup_record(data_dir: &Path) -> Option<OcrSetupRecord> {
    let bytes = fs::read(data_dir.join(SETUP_STATUS_FILENAME)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Persists `record` atomically into `data_dir/ocr-setup-status.json`.
pub fn write_setup_record(data_dir: &Path, record: &OcrSetupRecord) -> std::io::Result<PathBuf> {
    fs::create_dir_all(data_dir)?;
    let path = data_dir.join(SETUP_STATUS_FILENAME);
    let tmp = data_dir.join(format!("{SETUP_STATUS_FILENAME}.tmp"));
    let json = serde_json::to_vec_pretty(record)
        .map_err(|error| std::io::Error::other(format!("serialize setup status: {error}")))?;
    fs::write(&tmp, json)?;
    fs::rename(&tmp, &path)?;
    Ok(path)
}

/// Reads `runtime-config.json`, preferring the machine-specific copy in `data_dir`
/// over the packaged template in `install_root`.
pub fn read_runtime_config(install_root: &Path, data_dir: &Path) -> Option<RuntimeConfig> {
    read_runtime_config_file(&data_dir.join(RUNTIME_CONFIG_FILENAME))
        .or_else(|| read_runtime_config_file(&install_root.join(RUNTIME_CONFIG_FILENAME)))
}

fn read_runtime_config_file(path: &Path) -> Option<RuntimeConfig> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Writes `runtime-config.json` to `data_dir` and best-effort mirrors it into `install_root`.
pub fn write_runtime_config(
    install_root: &Path,
    data_dir: &Path,
    config: &RuntimeConfig,
) -> std::io::Result<PathBuf> {
    fs::create_dir_all(data_dir)?;
    let json = serde_json::to_vec_pretty(config)
        .map_err(|error| std::io::Error::other(format!("serialize runtime config: {error}")))?;
    let user_path = data_dir.join(RUNTIME_CONFIG_FILENAME);
    let tmp = data_dir.join(format!("{RUNTIME_CONFIG_FILENAME}.tmp"));
    fs::write(&tmp, &json)?;
    fs::rename(&tmp, &user_path)?;
    // Also update the install root copy when user-writable (e.g. %LOCALAPPDATA%\Programs\Gideon)
    // so run_windows_tensorrt.ps1 / run_windows_document.ps1 pick up the detected GPU.
    let _ = fs::write(install_root.join(RUNTIME_CONFIG_FILENAME), &json);
    Ok(user_path)
}

/// Runs `evidence-trt-broker doctor` to compile and verify the `TensorRT` OCR engines
/// for the local GPU, streaming stdout/stderr lines to `on_log` and persisting
/// the outcome in `data_dir/ocr-setup-status.json`.
pub fn run_ocr_doctor(
    install_root: &Path,
    data_dir: &Path,
    mut on_log: impl FnMut(&str),
) -> std::result::Result<OcrSetupRecord, String> {
    let status = HardwareStatus::detect_in(install_root, data_dir);
    // Compiling without the runtime would fail inside the worker with a bare
    // "DLL not found"; say what is actually missing instead.
    if let OcrReadiness::NeedsRuntime { reason, .. } = &status.readiness {
        return Err(reason.clone());
    }
    let broker_bin = status
        .layout
        .broker_bin
        .clone()
        .ok_or_else(|| "evidence-trt-broker executable is not installed".to_owned())?;
    let models_dir = status
        .layout
        .models_dir
        .clone()
        .ok_or_else(|| "TensorRT models directory is not installed".to_owned())?;
    let gpu = status
        .gpu
        .clone()
        .ok_or_else(|| "No NVIDIA GPU detected via nvidia-smi".to_owned())?;
    let config = status
        .build_runtime_config()
        .ok_or_else(|| "Could not resolve installed OCR model pack manifest".to_owned())?;

    on_log(&format!(
        "Detected GPU: {} ({} MiB VRAM, driver {})",
        gpu.name, gpu.total_vram_mib, gpu.driver_version
    ));
    write_runtime_config(&status.layout.install_root, data_dir, &config)
        .map_err(|error| format!("Could not write runtime-config.json: {error}"))?;
    on_log(&format!(
        "Running TensorRT doctor for pack `{}` (first compilation may take 5-10 minutes)...",
        config.ocr_model
    ));

    let mut command = Command::new(&broker_bin);
    command
        .arg("doctor")
        .arg("--models")
        .arg(&models_dir)
        .arg("--vram-budget")
        .arg(config.vram_budget.to_string())
        .arg("--gpu")
        .arg(&config.gpu)
        .arg("--tensorrt-version")
        .arg(&config.tensorrt_version)
        .arg("--model")
        .arg(&config.ocr_model)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(llm_ver) = &config.tensorrt_llm_version {
        command.arg("--tensorrt-llm-version").arg(llm_ver);
    }
    hide_console_window(&mut command);

    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not start {}: {error}", broker_bin.display()))?;

    let (tx, rx) = mpsc::channel::<String>();
    if let Some(stdout) = child.stdout.take() {
        let tx_out = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout)
                .lines()
                .map_while(std::result::Result::ok)
            {
                let _ = tx_out.send(line);
            }
        });
    }
    if let Some(stderr) = child.stderr.take() {
        let tx_err = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr)
                .lines()
                .map_while(std::result::Result::ok)
            {
                let _ = tx_err.send(line);
            }
        });
    }
    drop(tx);

    let mut last_non_empty = String::new();
    for line in rx {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            trimmed.clone_into(&mut last_non_empty);
            on_log(trimmed);
        }
    }

    let exit = child
        .wait()
        .map_err(|error| format!("Failed waiting for evidence-trt-broker doctor: {error}"))?;

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());

    if exit.success() {
        let record = OcrSetupRecord {
            verified: true,
            ocr_model: config.ocr_model,
            ocr_revision: config.ocr_revision,
            gpu_name: gpu.name,
            driver_version: gpu.driver_version,
            install_root: status.layout.install_root,
            updated_at_epoch_secs: now,
            last_error: None,
        };
        let _ = write_setup_record(data_dir, &record);
        on_log("TensorRT OCR engines compiled and verified successfully.");
        Ok(record)
    } else {
        let diagnostic = if last_non_empty.is_empty() {
            format!("evidence-trt-broker doctor exited with {exit}")
        } else {
            last_non_empty
        };
        let record = OcrSetupRecord {
            verified: false,
            ocr_model: config.ocr_model,
            ocr_revision: config.ocr_revision,
            gpu_name: gpu.name,
            driver_version: gpu.driver_version,
            install_root: status.layout.install_root,
            updated_at_epoch_secs: now,
            last_error: Some(diagnostic.clone()),
        };
        let _ = write_setup_record(data_dir, &record);
        Err(diagnostic)
    }
}

/// Runs `evidence-trt-broker doctor --model <speech_model>` on CPU (`vram_budget = 0`)
/// to verify the installed speech pack checksums and end-to-end 1-second decode probe.
pub fn run_speech_doctor(
    install_root: &Path,
    data_dir: &Path,
    mut on_log: impl FnMut(&str),
) -> std::result::Result<(String, String), String> {
    let status = HardwareStatus::detect_in(install_root, data_dir);
    if let SpeechReadiness::NeedsRuntime { reason, .. } = &status.speech_readiness {
        return Err(reason.clone());
    }
    let broker_bin = status
        .layout
        .broker_bin
        .clone()
        .ok_or_else(|| "evidence-trt-broker executable is not installed".to_owned())?;
    let models_dir = status
        .layout
        .models_dir
        .clone()
        .ok_or_else(|| "models directory is not installed".to_owned())?;
    let (model_id, revision) = status
        .layout
        .speech_model
        .clone()
        .ok_or_else(|| "speech model pack is not installed".to_owned())?;

    on_log(&format!("Verifying native CPU speech pack `{model_id}`..."));
    let mut command = Command::new(&broker_bin);
    command
        .arg("doctor")
        .arg("--models")
        .arg(&models_dir)
        .arg("--vram-budget")
        .arg("0")
        .arg("--gpu")
        .arg("none")
        .arg("--tensorrt-version")
        .arg("none")
        .arg("--model")
        .arg(&model_id)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_console_window(&mut command);
    let output = command
        .output()
        .map_err(|error| format!("Could not start {}: {error}", broker_bin.display()))?;
    for text in [
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    ] {
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            on_log(line);
        }
    }
    if output.status.success() {
        on_log(&format!("Speech pack `{model_id}` verified and ready."));
        Ok((model_id, revision))
    } else {
        let diag = String::from_utf8_lossy(&output.stderr)
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .map_or_else(
                || format!("evidence-trt-broker doctor exited with {}", output.status),
                str::to_owned,
            );
        Err(diag)
    }
}

/// Runs `evidence-trt-broker doctor --model <embed_model>` on CPU (`vram_budget = 0`)
/// to verify the installed visual finder pack checksums and ONNX load probe.
pub fn run_visual_doctor(
    install_root: &Path,
    data_dir: &Path,
    mut on_log: impl FnMut(&str),
) -> std::result::Result<(String, String), String> {
    let status = HardwareStatus::detect_in(install_root, data_dir);
    if let VisualReadiness::NeedsRuntime { reason, .. } = &status.visual_readiness {
        return Err(reason.clone());
    }
    let broker_bin = status
        .layout
        .broker_bin
        .clone()
        .ok_or_else(|| "evidence-trt-broker executable is not installed".to_owned())?;
    let models_dir = status
        .layout
        .models_dir
        .clone()
        .ok_or_else(|| "models directory is not installed".to_owned())?;
    let (model_id, revision) = status
        .layout
        .embed_model
        .clone()
        .ok_or_else(|| "visual finder model pack is not installed".to_owned())?;

    on_log(&format!("Verifying visual finder pack `{model_id}`..."));
    let mut command = Command::new(&broker_bin);
    command
        .arg("doctor")
        .arg("--models")
        .arg(&models_dir)
        .arg("--vram-budget")
        .arg("0")
        .arg("--gpu")
        .arg("none")
        .arg("--tensorrt-version")
        .arg("none")
        .arg("--model")
        .arg(&model_id)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_console_window(&mut command);
    let output = command
        .output()
        .map_err(|error| format!("Could not start {}: {error}", broker_bin.display()))?;
    for text in [
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    ] {
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            on_log(line);
        }
    }
    if output.status.success() {
        on_log(&format!(
            "Visual finder pack `{model_id}` verified and ready."
        ));
        Ok((model_id, revision))
    } else {
        let diag = String::from_utf8_lossy(&output.stderr)
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .map_or_else(
                || format!("evidence-trt-broker doctor exited with {}", output.status),
                str::to_owned,
            );
        Err(diag)
    }
}

/// Runs `evidence-trt-broker doctor --model <diarize_model>` on CPU (`vram_budget = 0`)
/// to verify the installed speaker diarization pack checksums and 1-second load probe.
pub fn run_diarization_doctor(
    install_root: &Path,
    data_dir: &Path,
    mut on_log: impl FnMut(&str),
) -> std::result::Result<(String, String), String> {
    let status = HardwareStatus::detect_in(install_root, data_dir);
    if let DiarizationReadiness::NeedsRuntime { reason, .. } = &status.diarization_readiness {
        return Err(reason.clone());
    }
    let broker_bin = status
        .layout
        .broker_bin
        .clone()
        .ok_or_else(|| "evidence-trt-broker executable is not installed".to_owned())?;
    let models_dir = status
        .layout
        .models_dir
        .clone()
        .ok_or_else(|| "models directory is not installed".to_owned())?;
    let (model_id, revision) = status
        .layout
        .diarize_model
        .clone()
        .ok_or_else(|| "speaker diarization model pack is not installed".to_owned())?;

    on_log(&format!(
        "Verifying native CPU speaker diarization pack `{model_id}`..."
    ));
    let mut command = Command::new(&broker_bin);
    command
        .arg("doctor")
        .arg("--models")
        .arg(&models_dir)
        .arg("--vram-budget")
        .arg("0")
        .arg("--gpu")
        .arg("none")
        .arg("--tensorrt-version")
        .arg("none")
        .arg("--model")
        .arg(&model_id)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_console_window(&mut command);
    let output = command
        .output()
        .map_err(|error| format!("Could not start {}: {error}", broker_bin.display()))?;
    for text in [
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    ] {
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            on_log(line);
        }
    }
    if output.status.success() {
        on_log(&format!(
            "Speaker diarization pack `{model_id}` verified and ready."
        ));
        Ok((model_id, revision))
    } else {
        let diag = String::from_utf8_lossy(&output.stderr)
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .map_or_else(
                || format!("evidence-trt-broker doctor exited with {}", output.status),
                str::to_owned,
            );
        Err(diag)
    }
}

/// Runs `evidence-trt-broker doctor --model <acoustic_model>` on CPU (`vram_budget = 0`)
/// to verify the installed acoustic event pack checksums and load probe.
pub fn run_acoustic_doctor(
    install_root: &Path,
    data_dir: &Path,
    mut on_log: impl FnMut(&str),
) -> std::result::Result<(String, String), String> {
    let status = HardwareStatus::detect_in(install_root, data_dir);
    if let AcousticReadiness::NeedsRuntime { reason, .. } = &status.acoustic_readiness {
        return Err(reason.clone());
    }
    let broker_bin = status
        .layout
        .broker_bin
        .clone()
        .ok_or_else(|| "evidence-trt-broker executable is not installed".to_owned())?;
    let models_dir = status
        .layout
        .models_dir
        .clone()
        .ok_or_else(|| "models directory is not installed".to_owned())?;
    let (model_id, revision) = status
        .layout
        .acoustic_model
        .clone()
        .ok_or_else(|| "acoustic event model pack is not installed".to_owned())?;

    on_log(&format!(
        "Verifying native CPU acoustic event pack `{model_id}`..."
    ));
    let mut command = Command::new(&broker_bin);
    command
        .arg("doctor")
        .arg("--models")
        .arg(&models_dir)
        .arg("--vram-budget")
        .arg("0")
        .arg("--gpu")
        .arg("none")
        .arg("--tensorrt-version")
        .arg("none")
        .arg("--model")
        .arg(&model_id)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_console_window(&mut command);
    let output = command
        .output()
        .map_err(|error| format!("Could not start {}: {error}", broker_bin.display()))?;
    for text in [
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    ] {
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            on_log(line);
        }
    }
    if output.status.success() {
        on_log(&format!(
            "Acoustic event pack `{model_id}` verified and ready."
        ));
        Ok((model_id, revision))
    } else {
        let diag = String::from_utf8_lossy(&output.stderr)
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .map_or_else(
                || format!("evidence-trt-broker doctor exited with {}", output.status),
                str::to_owned,
            );
        Err(diag)
    }
}

/// Runs `evidence-trt-broker doctor --model <caption_model>` to verify the
/// installed bounded VLM scene caption pack checksums and load probe.
pub fn run_caption_doctor(
    install_root: &Path,
    data_dir: &Path,
    mut on_log: impl FnMut(&str),
) -> std::result::Result<(String, String), String> {
    let status = HardwareStatus::detect_in(install_root, data_dir);
    if let CaptionReadiness::NeedsRuntime { reason, .. } = &status.caption_readiness {
        return Err(reason.clone());
    }
    let broker_bin = status
        .layout
        .broker_bin
        .clone()
        .ok_or_else(|| "evidence-trt-broker executable is not installed".to_owned())?;
    let models_dir = status
        .layout
        .models_dir
        .clone()
        .ok_or_else(|| "models directory is not installed".to_owned())?;
    let (model_id, revision) = status
        .layout
        .caption_model
        .clone()
        .ok_or_else(|| "VLM scene caption model pack is not installed".to_owned())?;

    on_log(&format!("Verifying VLM scene caption pack `{model_id}`..."));
    let mut command = Command::new(&broker_bin);
    command
        .arg("doctor")
        .arg("--models")
        .arg(&models_dir)
        .arg("--vram-budget")
        .arg("0")
        .arg("--gpu")
        .arg("none")
        .arg("--tensorrt-version")
        .arg("none")
        .arg("--model")
        .arg(&model_id)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_console_window(&mut command);
    let output = command
        .output()
        .map_err(|error| format!("Could not start {}: {error}", broker_bin.display()))?;
    for text in [
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    ] {
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            on_log(line);
        }
    }
    if output.status.success() {
        on_log(&format!(
            "VLM scene caption pack `{model_id}` verified and ready."
        ));
        Ok((model_id, revision))
    } else {
        let diag = String::from_utf8_lossy(&output.stderr)
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .map_or_else(
                || format!("evidence-trt-broker doctor exited with {}", output.status),
                str::to_owned,
            );
        Err(diag)
    }
}

/// On-demand supervisor for a local `evidence-trt-broker` child process.
///
/// The broker is started only when a queued adapter job actually requires local
/// inference and is terminated cleanly when the supervisor is dropped.
pub struct BrokerSupervisor {
    child: Option<Child>,
    endpoint: String,
    data_dir: PathBuf,
}

impl std::fmt::Debug for BrokerSupervisor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BrokerSupervisor")
            .field("running", &self.child.is_some())
            .field("endpoint", &self.endpoint)
            .field("data_dir", &self.data_dir)
            .finish_non_exhaustive()
    }
}

impl BrokerSupervisor {
    /// Creates an idle supervisor that will spawn `evidence-trt-broker` on demand.
    pub fn new(data_dir: impl Into<PathBuf>, endpoint: impl Into<String>) -> Self {
        Self {
            child: None,
            endpoint: endpoint.into(),
            data_dir: data_dir.into(),
        }
    }

    /// Ensures the local broker process is running for `self.endpoint`.
    ///
    /// If the broker is not installed (for example, in tests or CPU-only setups),
    /// returns `Ok(false)` so an external or fixture broker can still serve the endpoint.
    pub fn ensure_running(&mut self) -> std::result::Result<bool, String> {
        if let Some(child) = self.child.as_mut() {
            match child.try_wait() {
                Ok(None) => return Ok(true),
                Ok(Some(_)) | Err(_) => {
                    self.child = None;
                }
            }
        }
        let layout = RuntimeLayout::discover();
        let (Some(broker_bin), Some(models_dir)) =
            (layout.broker_bin.clone(), layout.models_dir.clone())
        else {
            return Ok(false);
        };
        let config = read_runtime_config(&layout.install_root, &self.data_dir).or_else(|| {
            let status = HardwareStatus::detect_with_layout(
                layout.clone(),
                &self.data_dir,
                probe_nvidia_gpu(),
            );
            status.build_runtime_config()
        });
        let (vram_budget, gpu, tensorrt_version, tensorrt_llm_version) = match config {
            Some(cfg) => (
                cfg.vram_budget,
                cfg.gpu,
                cfg.tensorrt_version,
                cfg.tensorrt_llm_version,
            ),
            None if layout.has_speech_payload()
                || layout.has_visual_payload()
                || layout.has_diarization_payload() =>
            {
                (0, "none".to_owned(), "none".to_owned(), None)
            }
            None => return Ok(false),
        };

        let _ = fs::create_dir_all(&self.data_dir);
        let log_path = self.data_dir.join("broker.log");
        let log_file = File::create(&log_path).ok();
        let err_file = log_file.as_ref().and_then(|file| file.try_clone().ok());

        let mut command = Command::new(&broker_bin);
        command
            .arg("serve")
            .arg("--endpoint")
            .arg(&self.endpoint)
            .arg("--models")
            .arg(&models_dir)
            .arg("--vram-budget")
            .arg(vram_budget.to_string())
            .arg("--gpu")
            .arg(&gpu)
            .arg("--tensorrt-version")
            .arg(&tensorrt_version)
            .stdin(Stdio::null());
        if let Some(llm_ver) = &tensorrt_llm_version {
            command.arg("--tensorrt-llm-version").arg(llm_ver);
        }
        if let Some(out) = log_file {
            command.stdout(Stdio::from(out));
        } else {
            command.stdout(Stdio::null());
        }
        if let Some(err) = err_file {
            command.stderr(Stdio::from(err));
        } else {
            command.stderr(Stdio::null());
        }
        hide_console_window(&mut command);

        let mut child = command
            .spawn()
            .map_err(|error| format!("Could not start {}: {error}", broker_bin.display()))?;

        // Give the server a brief moment to bind its named pipe / socket and catch immediate failure.
        for _ in 0..10 {
            if let Ok(Some(exit)) = child.try_wait() {
                let diag = fs::read_to_string(&log_path)
                    .unwrap_or_default()
                    .lines()
                    .rev()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("broker exited immediately")
                    .to_owned();
                return Err(format!("evidence-trt-broker exited with {exit}: {diag}"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.child = Some(child);
        Ok(true)
    }

    /// Terminates the supervised broker child if running.
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
    }
}

impl Drop for BrokerSupervisor {
    fn drop(&mut self) {
        self.stop();
    }
}

fn find_exe(dirs: &[&Path], stem: &str) -> Option<PathBuf> {
    let filename = if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_owned()
    };
    for dir in dirs {
        let candidate = dir.join(&filename);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_exe_on_path(stem: &str) -> Option<PathBuf> {
    let filename = if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_owned()
    };
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(&filename);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn read_pack_identity(models_dir: &Path, pack_id: &str) -> Option<(String, String)> {
    let preferred = models_dir.join(pack_id).join("manifest.json");
    if let Ok(bytes) = fs::read(&preferred)
        && let Ok(manifest) = serde_json::from_slice::<MinimalPackManifest>(&bytes)
    {
        return Some((manifest.id, manifest.revision));
    }
    None
}

fn normalize_path_for_compare(path: &Path) -> String {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        text.to_ascii_lowercase()
    } else {
        text
    }
}

#[cfg(target_os = "windows")]
fn hide_console_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(target_os = "windows"))]
fn hide_console_window(_command: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nvidia_smi_csv_output() {
        let sample = "NVIDIA GeForce RTX 4060 Laptop GPU, 8188, 566.36\n";
        let gpu = parse_nvidia_smi_csv(sample).expect("parsed GPU");
        assert_eq!(gpu.name, "NVIDIA GeForce RTX 4060 Laptop GPU");
        assert_eq!(gpu.total_vram_mib, 8188);
        assert_eq!(gpu.driver_version, "566.36");
        assert_eq!(parse_nvidia_smi_csv(""), None);
        assert_eq!(parse_nvidia_smi_csv("bad, line"), None);
    }

    #[test]
    fn vram_budget_leaves_headroom_and_fits_ocr_pack() {
        let budget_8g = recommended_vram_budget(8192);
        assert!(budget_8g >= MIN_OCR_VRAM_BUDGET);
        assert!(budget_8g < 8192 * 1024 * 1024);

        let budget_3g = recommended_vram_budget(3072);
        assert!(budget_3g >= MIN_OCR_VRAM_BUDGET);
    }

    #[test]
    fn readiness_tracks_pack_gpu_driver_and_install_path() {
        let temp = tempfile::tempdir().expect("tempdir");
        let install = temp.path().join("install");
        let data = temp.path().join("data");
        let bin = install.join("bin");
        let ocr_pack = install.join("models").join("turbo-ocr");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&ocr_pack).unwrap();
        fs::create_dir_all(&data).unwrap();

        let ext = if cfg!(windows) { ".exe" } else { "" };
        for name in [
            "evidence-trt-broker",
            "evidence-trt-lege-ocr-bridge",
            "lege-ocr",
            "evidence-document",
        ] {
            fs::write(bin.join(format!("{name}{ext}")), b"stub").unwrap();
        }
        fs::write(
            ocr_pack.join("manifest.json"),
            r#"{"id":"turbo-ocr","revision":"rev-1"}"#,
        )
        .unwrap();

        let layout = RuntimeLayout::discover_from(&install);
        assert!(layout.has_ocr_payload());

        let gpu = NvidiaGpuInfo {
            name: "NVIDIA RTX 4060".to_owned(),
            total_vram_mib: 8192,
            driver_version: "566.36".to_owned(),
            compute_capability: Some("8.9".to_owned()),
        };

        // No GPU -> NoNvidiaGpu
        let s_no_gpu = HardwareStatus::detect_with_layout(layout.clone(), &data, None);
        assert_eq!(s_no_gpu.readiness, OcrReadiness::NoNvidiaGpu);

        // GPU present, never compiled -> NeedsCompile
        let s_cold = HardwareStatus::detect_with_layout(layout.clone(), &data, Some(gpu.clone()));
        assert!(matches!(
            s_cold.readiness,
            OcrReadiness::NeedsCompile { .. }
        ));
        assert!(
            s_cold
                .document_ocr_profile(&data.join("evidence.sqlite"))
                .is_none()
        );

        // Matching verified record -> Ready
        let rec = OcrSetupRecord {
            verified: true,
            ocr_model: "turbo-ocr".to_owned(),
            ocr_revision: "rev-1".to_owned(),
            gpu_name: gpu.name.clone(),
            driver_version: gpu.driver_version.clone(),
            install_root: layout.install_root.clone(),
            updated_at_epoch_secs: 1,
            last_error: None,
        };
        write_setup_record(&data, &rec).unwrap();
        let s_ready = HardwareStatus::detect_with_layout(layout.clone(), &data, Some(gpu.clone()));
        assert!(matches!(s_ready.readiness, OcrReadiness::Ready { .. }));
        assert!(
            s_ready
                .document_ocr_profile(&data.join("evidence.sqlite"))
                .is_some()
        );

        // Driver upgrade invalidates readiness -> NeedsCompile
        let newer_gpu = NvidiaGpuInfo {
            driver_version: "570.12".to_owned(),
            ..gpu
        };
        let s_driver = HardwareStatus::detect_with_layout(layout, &data, Some(newer_gpu));
        assert!(matches!(
            s_driver.readiness,
            OcrReadiness::NeedsCompile { .. }
        ));
    }

    fn locked_file(member: &str, size: u64, architecture: Option<&str>) -> TensorRtRuntimeFile {
        TensorRtRuntimeFile {
            member: format!("tensorrt_libs/{member}"),
            path: format!("models/turbo-ocr/runtime/{member}"),
            size,
            compressed_size: size,
            sha256: "0".repeat(64),
            architecture: architecture.map(str::to_owned),
        }
    }

    fn sample_lock() -> TensorRtRuntimeLock {
        TensorRtRuntimeLock {
            schema_version: 1,
            tensorrt_version: "11.5.0.63".to_owned(),
            cuda_major: 13,
            minimum_driver_major: 580,
            source: TensorRtRuntimeSource {
                url: "https://pypi.nvidia.com/tensorrt-cu13-libs/x.whl".to_owned(),
                size: 1,
                sha256: "0".repeat(64),
            },
            pack: "models/turbo-ocr".to_owned(),
            license_url: "https://docs.nvidia.com/".to_owned(),
            files: vec![
                locked_file("nvinfer_11.dll", 4, None),
                locked_file("nvinfer_builder_resource_sm89_11.dll", 3, Some("sm89")),
                locked_file("nvinfer_builder_resource_ptx_11.dll", 2, Some("ptx")),
            ],
        }
    }

    #[test]
    fn a_gpu_gets_its_own_builder_or_the_ptx_one() {
        let lock = sample_lock();
        let names = |caps: &[&str]| {
            let caps: Vec<String> = caps.iter().map(|c| (*c).to_owned()).collect();
            lock.files_for(&caps)
                .expect("files")
                .iter()
                .map(|file| file.architecture.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&["8.9"]), vec![None, Some("sm89".to_owned())]);
        assert_eq!(names(&["12.1"]), vec![None, Some("ptx".to_owned())]);
        assert!(lock.files_for(&[]).is_err());
        assert!(lock.driver_supported("581.42"));
        assert!(!lock.driver_supported("566.36"));
        assert!(lock.driver_supported("unknown"));

        let mut escaping = sample_lock();
        escaping.files[0].path = "../../outside.dll".to_owned();
        assert!(escaping.validate().is_err());
        assert!(sample_lock().validate().is_ok());
    }

    #[test]
    fn a_download_install_needs_its_runtime_before_it_can_compile() {
        let temp = tempfile::tempdir().expect("tempdir");
        let install = temp.path().join("install");
        let data = temp.path().join("data");
        let bin = install.join("bin");
        let runtime = install.join("models").join("turbo-ocr").join("runtime");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&runtime).unwrap();
        let ext = if cfg!(windows) { ".exe" } else { "" };
        for name in [
            "evidence-trt-broker",
            "evidence-trt-lege-ocr-bridge",
            "lege-ocr",
        ] {
            fs::write(bin.join(format!("{name}{ext}")), b"stub").unwrap();
        }
        fs::write(
            install
                .join("models")
                .join("turbo-ocr")
                .join("manifest.json"),
            r#"{"id":"turbo-ocr","revision":"rev-1"}"#,
        )
        .unwrap();
        fs::write(
            install.join(TENSORRT_RUNTIME_LOCK_FILENAME),
            serde_json::to_vec(&sample_lock()).unwrap(),
        )
        .unwrap();
        let gpu = NvidiaGpuInfo {
            name: "NVIDIA RTX 4060".to_owned(),
            total_vram_mib: 8192,
            driver_version: "581.42".to_owned(),
            compute_capability: Some("8.9".to_owned()),
        };

        let missing = HardwareStatus::detect_with_layout(
            RuntimeLayout::discover_from(&install),
            &data,
            Some(gpu.clone()),
        );
        assert!(matches!(
            missing.readiness,
            OcrReadiness::NeedsRuntime { .. }
        ));

        let old_driver = NvidiaGpuInfo {
            driver_version: "566.36".to_owned(),
            ..gpu.clone()
        };
        let too_old = HardwareStatus::detect_with_layout(
            RuntimeLayout::discover_from(&install),
            &data,
            Some(old_driver),
        );
        assert!(
            matches!(&too_old.readiness, OcrReadiness::NeedsRuntime { reason, .. } if reason.contains("driver"))
        );

        // The runtime library and this GPU's builder, at their pinned sizes;
        // the PTX builder this GPU does not need stays absent.
        fs::write(runtime.join("nvinfer_11.dll"), b"1234").unwrap();
        fs::write(runtime.join("nvinfer_builder_resource_sm89_11.dll"), b"123").unwrap();
        let fetched = HardwareStatus::detect_with_layout(
            RuntimeLayout::discover_from(&install),
            &data,
            Some(gpu),
        );
        assert!(matches!(
            fetched.readiness,
            OcrReadiness::NeedsCompile { .. }
        ));
    }

    #[test]
    fn cpu_only_install_with_speech_and_ffmpeg_yields_audio_and_video_profiles() {
        let temp = tempfile::tempdir().expect("tempdir");
        let install = temp.path().join("install");
        let data = temp.path().join("data");
        let bin = install.join("bin");
        let speech_pack = install.join("models").join(DEFAULT_SPEECH_MODEL_ID);
        let speech_models = speech_pack.join("models");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&speech_models).unwrap();
        fs::create_dir_all(&data).unwrap();

        let ext = if cfg!(windows) { ".exe" } else { "" };
        for name in [
            "evidence-trt-broker",
            "evidence-audio",
            "evidence-video",
            "ffmpeg",
            "ffprobe",
        ] {
            fs::write(bin.join(format!("{name}{ext}")), b"stub").unwrap();
        }
        fs::write(
            speech_pack.join("manifest.json"),
            r#"{"id":"parakeet-tdt-0.6b-v3","revision":"rev-speech"}"#,
        )
        .unwrap();
        let lock = SpeechRuntimeLock {
            schema_version: 1,
            model_id: DEFAULT_SPEECH_MODEL_ID.to_owned(),
            revision: "rev-speech".to_owned(),
            pack: format!("models/{DEFAULT_SPEECH_MODEL_ID}"),
            license: "CC-BY-4.0".to_owned(),
            license_url: "https://creativecommons.org/licenses/by/4.0/".to_owned(),
            files: vec![SpeechRuntimeFile {
                role: "encoder".to_owned(),
                url: "https://huggingface.co/example/encoder.int8.onnx".to_owned(),
                path: format!("models/{DEFAULT_SPEECH_MODEL_ID}/models/encoder.int8.onnx"),
                size: 5,
                sha256: "a".repeat(64),
            }],
        };
        fs::write(
            install.join(SPEECH_RUNTIME_LOCK_FILENAME),
            serde_json::to_vec(&lock).unwrap(),
        )
        .unwrap();

        // Missing locked speech weight -> NeedsRuntime, video still ready (scenes only).
        let pending =
            HardwareStatus::detect_with_layout(RuntimeLayout::discover_from(&install), &data, None);
        assert!(matches!(
            pending.speech_readiness,
            SpeechReadiness::NeedsRuntime { .. }
        ));
        let p_profiles = pending.intake_profiles(&data.join("evidence.sqlite"));
        assert!(p_profiles.document_ocr.is_none());
        assert!(p_profiles.audio.is_none());
        let p_video = p_profiles.video.expect("video scenes ready with ffmpeg");
        assert!(p_video.ocr.is_none());
        assert!(p_video.speech.is_none());

        // Weight downloaded at pinned size -> Ready, audio + video (with speech, no OCR) ready.
        fs::write(speech_models.join("encoder.int8.onnx"), b"12345").unwrap();
        let ready =
            HardwareStatus::detect_with_layout(RuntimeLayout::discover_from(&install), &data, None);
        assert!(matches!(
            ready.speech_readiness,
            SpeechReadiness::Ready { .. }
        ));
        let profiles = ready.intake_profiles(&data.join("evidence.sqlite"));
        assert!(profiles.document_ocr.is_none());
        assert!(profiles.audio.is_some());
        let video = profiles.video.expect("video profile");
        assert!(video.ocr.is_none());
        assert_eq!(
            video.speech,
            Some((DEFAULT_SPEECH_MODEL_ID.to_owned(), "rev-speech".to_owned()))
        );
    }

    #[test]
    fn visual_finder_pack_readiness_and_profile_follow_lock_and_files() {
        let temp = tempfile::tempdir().expect("tempdir");
        let install = temp.path().join("install");
        let data = temp.path().join("data");
        let bin = install.join("bin");
        let visual_pack = install.join("models").join(DEFAULT_EMBED_MODEL_ID);
        let visual_model = visual_pack.join("model");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&visual_model).unwrap();
        fs::create_dir_all(&data).unwrap();

        let ext = if cfg!(windows) { ".exe" } else { "" };
        for name in ["evidence-trt-broker", "evidence-video"] {
            fs::write(bin.join(format!("{name}{ext}")), b"stub").unwrap();
        }
        fs::write(
            visual_pack.join("manifest.json"),
            r#"{"id":"siglip2-base-patch16-384","revision":"rev-visual"}"#,
        )
        .unwrap();
        let lock = VisualRuntimeLock {
            schema_version: 1,
            model_id: DEFAULT_EMBED_MODEL_ID.to_owned(),
            revision: "rev-visual".to_owned(),
            pack: format!("models/{DEFAULT_EMBED_MODEL_ID}"),
            license: "Apache-2.0".to_owned(),
            license_url: "https://www.apache.org/licenses/LICENSE-2.0".to_owned(),
            files: vec![VisualRuntimeFile {
                role: "vision_encoder".to_owned(),
                url: "https://huggingface.co/example/vision_model_int8.onnx".to_owned(),
                path: format!("models/{DEFAULT_EMBED_MODEL_ID}/model/vision_model_int8.onnx"),
                size: 6,
                sha256: "b".repeat(64),
            }],
        };
        fs::write(
            install.join(VISUAL_RUNTIME_LOCK_FILENAME),
            serde_json::to_vec(&lock).unwrap(),
        )
        .unwrap();

        let pending =
            HardwareStatus::detect_with_layout(RuntimeLayout::discover_from(&install), &data, None);
        assert!(matches!(
            pending.visual_readiness,
            VisualReadiness::NeedsRuntime { .. }
        ));
        assert!(
            pending
                .visual_intake_profile(&data.join("evidence.sqlite"))
                .is_none()
        );

        fs::write(visual_model.join("vision_model_int8.onnx"), b"123456").unwrap();
        let ready =
            HardwareStatus::detect_with_layout(RuntimeLayout::discover_from(&install), &data, None);
        assert!(matches!(
            ready.visual_readiness,
            VisualReadiness::Ready { .. }
        ));
        let profile = ready
            .visual_intake_profile(&data.join("evidence.sqlite"))
            .expect("visual intake profile");
        assert_eq!(profile.model_id, DEFAULT_EMBED_MODEL_ID);
        assert_eq!(profile.model_revision, "rev-visual");
    }

    #[test]
    fn diarization_pack_readiness_and_profile_follow_lock_and_files() {
        let temp = tempfile::tempdir().expect("tempdir");
        let install = temp.path().join("install");
        let data = temp.path().join("data");
        let bin = install.join("bin");
        let diarize_pack = install.join("models").join(DEFAULT_DIARIZATION_MODEL_ID);
        let diarize_models = diarize_pack.join("models");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&diarize_models).unwrap();
        fs::create_dir_all(&data).unwrap();

        let ext = if cfg!(windows) { ".exe" } else { "" };
        for name in ["evidence-trt-broker", "evidence-audio"] {
            fs::write(bin.join(format!("{name}{ext}")), b"stub").unwrap();
        }
        fs::write(
            diarize_pack.join("manifest.json"),
            r#"{"id":"speaker-turns","revision":"rev-diarize"}"#,
        )
        .unwrap();
        let lock = DiarizationRuntimeLock {
            schema_version: 1,
            model_id: DEFAULT_DIARIZATION_MODEL_ID.to_owned(),
            revision: "rev-diarize".to_owned(),
            pack: format!("models/{DEFAULT_DIARIZATION_MODEL_ID}"),
            license: "MIT / Apache-2.0 / CC-BY-4.0".to_owned(),
            license_url: "https://creativecommons.org/licenses/by/4.0/".to_owned(),
            files: vec![DiarizationRuntimeFile {
                role: "segmentation".to_owned(),
                url: "https://huggingface.co/example/segmentation.onnx".to_owned(),
                path: format!("models/{DEFAULT_DIARIZATION_MODEL_ID}/models/segmentation.onnx"),
                size: 7,
                sha256: "c".repeat(64),
            }],
        };
        fs::write(
            install.join(DIARIZATION_RUNTIME_LOCK_FILENAME),
            serde_json::to_vec(&lock).unwrap(),
        )
        .unwrap();

        let pending =
            HardwareStatus::detect_with_layout(RuntimeLayout::discover_from(&install), &data, None);
        assert!(matches!(
            pending.diarization_readiness,
            DiarizationReadiness::NeedsRuntime { .. }
        ));
        assert!(
            pending
                .diarization_intake_profile(&data.join("evidence.sqlite"))
                .is_none()
        );

        fs::write(diarize_models.join("segmentation.onnx"), b"1234567").unwrap();
        let ready =
            HardwareStatus::detect_with_layout(RuntimeLayout::discover_from(&install), &data, None);
        assert!(matches!(
            ready.diarization_readiness,
            DiarizationReadiness::Ready { .. }
        ));
        let profile = ready
            .diarization_intake_profile(&data.join("evidence.sqlite"))
            .expect("diarization intake profile");
        assert_eq!(profile.model_id, DEFAULT_DIARIZATION_MODEL_ID);
        assert_eq!(profile.model_revision, "rev-diarize");
    }

    #[test]
    fn dev_install_root_detects_marker_in_parent_of_bin_or_exe_dir() {
        let temp = tempfile::tempdir().unwrap();
        let dev_root = temp.path().join("dev-install");
        let bin_dir = dev_root.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let exe = bin_dir.join("gideon-desktop.exe");
        fs::write(&exe, b"stub").unwrap();

        assert!(dev_install_root_from_exe(&exe).is_none());

        fs::write(dev_root.join(DEV_INSTALL_MARKER), b"dev\n").unwrap();
        assert_eq!(
            dev_install_root_from_exe(&exe).as_deref(),
            Some(dev_root.as_path())
        );

        let flat_root = temp.path().join("flat-dev");
        fs::create_dir_all(&flat_root).unwrap();
        fs::write(flat_root.join(DEV_INSTALL_MARKER), b"dev\n").unwrap();
        let flat_exe = flat_root.join("gideon-desktop.exe");
        fs::write(&flat_exe, b"stub").unwrap();
        assert_eq!(
            dev_install_root_from_exe(&flat_exe).as_deref(),
            Some(flat_root.as_path())
        );

        let nested_root = temp.path().join("nested-dev");
        let nested_bin = nested_root.join("app").join("bin");
        fs::create_dir_all(&nested_bin).unwrap();
        fs::write(nested_root.join(DEV_INSTALL_MARKER), b"dev\n").unwrap();
        let nested_exe = nested_bin.join("gideon-desktop.exe");
        fs::write(&nested_exe, b"stub").unwrap();
        assert_eq!(
            dev_install_root_from_exe(&nested_exe).as_deref(),
            Some(nested_root.as_path())
        );
    }
}
