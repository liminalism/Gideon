//! Evidence protocol worker for native `sherpa-onnx` offline speaker diarization.
//!
//! Serves `Operation::DiarizeAudio` on CPU by bridging the framed `evidence.trt`
//! protocol to the pack's prebuilt `sherpa-onnx-offline-speaker-diarization`
//! binary running PyAnnote Segmentation 3.0 (MIT) + WeSpeaker ResNet34-LM
//! (Apache-2.0 / CC-BY-4.0 VoxCeleb).
//!
//! Hard evidentiary rules enforced inside this worker:
//! - Every returned turn carries strictly an anonymous `SPEAKER_nn` label
//!   renumbered deterministically by order of first appearance (`SPEAKER_00`
//!   first).
//! - Clustering distances, embedding similarities, confidence values, and total
//!   speaker counts never leave the worker.
//! - The clustering threshold and turn-smoothing constants are pinned in the
//!   pack manifest revision, never tuned per recording.
//! - Runs in an isolated child process with pack-local `onnxruntime.dll` so
//!   Gideon stays `unsafe_code = "forbid"` and immune to System32's stale ORT.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use clap::{Parser, Subcommand};
use evidence_trt::frame::{read_frame, write_frame};
use evidence_trt::manifest::{Artifact, MANIFEST_VERSION};
use evidence_trt::{
    ModelManifest, Operation, Request, RequestEnvelope, Response, ResponseEnvelope, ResultBody,
    RuntimeKind, SpeakerTurn,
};
use sha2::{Digest, Sha256};

/// Installed pack identifier the adapters and GUI prefer for diarization.
pub const DEFAULT_DIARIZATION_MODEL_ID: &str = "speaker-turns";
/// Conservative resident-memory estimate (1 GiB) used for CPU RAM admission.
const DEFAULT_RESIDENT_BYTES: u64 = 1024 * 1024 * 1024;
/// Sample rate the audio adapter sends and PyAnnote/WeSpeaker expect.
const EXPECTED_RATE: u32 = 16_000;
/// Media type of the broker's PCM payload.
const PCM_MEDIA_TYPE: &str = "audio/x-f32le";
/// Default pinned agglomerative clustering threshold for WeSpeaker ResNet34-LM.
const DEFAULT_CLUSTER_THRESHOLD: &str = "0.50";
/// Minimum speech turn duration in seconds.
const DEFAULT_MIN_DURATION_ON: &str = "0.30";
/// Minimum gap in seconds between same-speaker turns before merging.
const DEFAULT_MIN_DURATION_OFF: &str = "0.50";

#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: WorkerCommand,
}

#[derive(Debug, Subcommand)]
enum WorkerCommand {
    /// Bridge the Evidence framed protocol to `sherpa-onnx-offline-speaker-diarization`.
    Serve {
        /// Native `sherpa-onnx-offline-speaker-diarization` executable, relative to pack.
        #[arg(long)]
        engine: PathBuf,
        /// PyAnnote segmentation ONNX graph (`models/segmentation.onnx`), relative to pack.
        #[arg(long)]
        segmentation: PathBuf,
        /// Speaker embedding ONNX graph (`models/embedding.onnx`), relative to pack.
        #[arg(long)]
        embedding: PathBuf,
        /// App-local runtime directories prepended to child PATH.
        #[arg(long)]
        runtime_dir: Vec<PathBuf>,
        /// Pinned clustering distance threshold (formatted decimal string).
        #[arg(long, default_value = DEFAULT_CLUSTER_THRESHOLD)]
        cluster_threshold: String,
        /// Pinned minimum speech turn duration in seconds.
        #[arg(long, default_value = DEFAULT_MIN_DURATION_ON)]
        min_duration_on: String,
        /// Pinned minimum gap between same-speaker turns before merging, in seconds.
        #[arg(long, default_value = DEFAULT_MIN_DURATION_OFF)]
        min_duration_off: String,
        /// CPU threads handed to ONNX Runtime; defaults to `min(cpus, 8)`.
        #[arg(long)]
        threads: Option<usize>,
        /// Extra arguments inserted before model flags (used by test fixtures).
        #[arg(long, allow_hyphen_values = true)]
        engine_arg: Vec<OsString>,
    },
    /// Assemble a checksummed `speaker-turns` diarization model pack.
    Pack {
        /// Path to PyAnnote segmentation ONNX file (`model.onnx` / `segmentation.onnx`).
        #[arg(long)]
        segmentation: PathBuf,
        /// Path to WeSpeaker embedding ONNX file (`wespeaker_en_voxceleb_resnet34_LM.onnx`).
        #[arg(long)]
        embedding: PathBuf,
        /// Prebuilt `sherpa-onnx-offline-speaker-diarization` executable.
        #[arg(long)]
        engine: PathBuf,
        /// Runtime DLLs to ship alongside the engine (for example `onnxruntime.dll`).
        #[arg(long)]
        runtime_dll: Vec<PathBuf>,
        /// Pack directory to create.
        #[arg(long)]
        out: PathBuf,
        /// Stable model identifier.
        #[arg(long, default_value = DEFAULT_DIARIZATION_MODEL_ID)]
        id: String,
        /// Pinned clustering distance threshold.
        #[arg(long, default_value = DEFAULT_CLUSTER_THRESHOLD)]
        cluster_threshold: String,
        /// Pinned minimum speech turn duration in seconds.
        #[arg(long, default_value = DEFAULT_MIN_DURATION_ON)]
        min_duration_on: String,
        /// Pinned minimum gap before merging same-speaker turns, in seconds.
        #[arg(long, default_value = DEFAULT_MIN_DURATION_OFF)]
        min_duration_off: String,
        /// CPU RAM admission estimate in bytes.
        #[arg(long, default_value_t = DEFAULT_RESIDENT_BYTES)]
        estimated_bytes: u64,
        /// Optional thread count pinned in `worker_args`.
        #[arg(long)]
        threads: Option<usize>,
    },
    /// Internal deterministic engine fixture used by integration tests.
    #[command(hide = true)]
    DiarizeFixture {
        /// Raw arguments passed by `serve`.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        arguments: Vec<OsString>,
    },
}

fn main() {
    if let Err(error) = run() {
        eprintln!("evidence-trt-diarize-worker: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        WorkerCommand::Serve {
            engine,
            segmentation,
            embedding,
            runtime_dir,
            cluster_threshold,
            min_duration_on,
            min_duration_off,
            threads,
            engine_arg,
        } => serve(&EngineConfig::resolve(
            &engine,
            &segmentation,
            &embedding,
            &runtime_dir,
            cluster_threshold,
            min_duration_on,
            min_duration_off,
            threads,
            engine_arg,
        )?),
        WorkerCommand::Pack {
            segmentation,
            embedding,
            engine,
            runtime_dll,
            out,
            id,
            cluster_threshold,
            min_duration_on,
            min_duration_off,
            estimated_bytes,
            threads,
        } => pack(&PackRequest {
            segmentation,
            embedding,
            engine,
            runtime_dlls: runtime_dll,
            out,
            id,
            cluster_threshold,
            min_duration_on,
            min_duration_off,
            estimated_bytes,
            threads,
        }),
        WorkerCommand::DiarizeFixture { arguments } => diarize_fixture(&arguments),
    }
}

#[derive(Debug)]
struct EngineConfig {
    engine: PathBuf,
    segmentation: PathBuf,
    embedding: PathBuf,
    runtime_dirs: Vec<PathBuf>,
    cluster_threshold: String,
    min_duration_on: String,
    min_duration_off: String,
    threads: usize,
    engine_args: Vec<OsString>,
}

impl EngineConfig {
    #[allow(clippy::too_many_arguments)]
    fn resolve(
        engine: &Path,
        segmentation: &Path,
        embedding: &Path,
        runtime_dirs: &[PathBuf],
        cluster_threshold: String,
        min_duration_on: String,
        min_duration_off: String,
        threads: Option<usize>,
        engine_args: Vec<OsString>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let pack_root = std::env::current_dir()?.canonicalize()?;
        let mut resolved_dirs = Vec::with_capacity(runtime_dirs.len());
        for dir in runtime_dirs {
            resolved_dirs.push(resolve_pack_path(&pack_root, dir)?);
        }
        let default_threads = std::thread::available_parallelism()
            .map_or(4, std::num::NonZeroUsize::get)
            .clamp(1, 8);
        Ok(Self {
            engine: resolve_pack_path(&pack_root, engine)?,
            segmentation: resolve_pack_path(&pack_root, segmentation)?,
            embedding: resolve_pack_path(&pack_root, embedding)?,
            runtime_dirs: resolved_dirs,
            cluster_threshold,
            min_duration_on,
            min_duration_off,
            threads: threads.unwrap_or(default_threads).max(1),
            engine_args,
        })
    }

    fn run_diarize(&self, wav_path: &Path) -> Result<Vec<SpeakerTurn>, String> {
        let mut command = Command::new(&self.engine);
        command
            .args(&self.engine_args)
            .arg(format!(
                "--segmentation.pyannote-model={}",
                self.segmentation.display()
            ))
            .arg("--segmentation.provider=cpu")
            .arg(format!("--segmentation.num-threads={}", self.threads))
            .arg(format!("--embedding.model={}", self.embedding.display()))
            .arg("--embedding.provider=cpu")
            .arg(format!("--embedding.num-threads={}", self.threads))
            .arg("--clustering.num-clusters=-1")
            .arg(format!(
                "--clustering.cluster-threshold={}",
                self.cluster_threshold
            ))
            .arg("--clustering.compute-confidence=false")
            .arg(format!("--min-duration-on={}", self.min_duration_on))
            .arg(format!("--min-duration-off={}", self.min_duration_off))
            .arg("--print-args=false")
            .arg(wav_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if !self.runtime_dirs.is_empty() {
            let mut paths = self.runtime_dirs.clone();
            if let Some(existing) = std::env::var_os("PATH") {
                paths.extend(std::env::split_paths(&existing));
            }
            if let Ok(joined) = std::env::join_paths(paths) {
                command.env("PATH", joined);
            }
        }
        hide_console_window(&mut command);
        let output = command.output().map_err(|error| {
            format!(
                "could not launch diarization engine {}: {error}",
                self.engine.display()
            )
        })?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !output.status.success() {
            let diag = stderr
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty())
                .or_else(|| stdout.lines().rev().find(|line| !line.trim().is_empty()))
                .unwrap_or("no diagnostic output");
            return Err(format!(
                "diarization engine exited with {}: {diag}",
                output.status
            ));
        }
        parse_diarization_stdout(&stdout)
    }

    fn probe(&self) -> Result<(), String> {
        let temp = tempfile::tempdir().map_err(|e| format!("creating probe tempdir: {e}"))?;
        let wav_path = temp.path().join("probe.wav");
        // 1.0 second of 16 kHz mono silence/tone to verify both ONNX graphs
        // load through pack-local onnxruntime.dll and execute cleanly.
        let samples = vec![0.0_f32; EXPECTED_RATE as usize];
        write_pcm16_wav(&wav_path, &samples, EXPECTED_RATE)?;
        let _turns = self.run_diarize(&wav_path)?;
        Ok(())
    }

    fn diarize_pcm(&self, samples: &[f32]) -> Result<Vec<SpeakerTurn>, String> {
        if samples.is_empty() {
            return Ok(Vec::new());
        }
        let temp = tempfile::tempdir().map_err(|e| format!("creating diarization tempdir: {e}"))?;
        let wav_path = temp.path().join("input.wav");
        write_pcm16_wav(&wav_path, samples, EXPECTED_RATE)?;
        self.run_diarize(&wav_path)
    }
}

fn serve(config: &EngineConfig) -> Result<(), Box<dyn std::error::Error>> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = stdin.lock();
    let mut writer = BufWriter::new(stdout.lock());
    let mut loaded_model: Option<String> = None;

    while let Some((envelope, payload)) = read_frame::<_, RequestEnvelope>(&mut reader)? {
        let response = match envelope.validate() {
            Err(error) => ResponseEnvelope::new(
                envelope.id,
                Response::Error {
                    code: "incompatible_protocol".to_owned(),
                    message: error.to_string(),
                },
            ),
            Ok(()) => handle_request(config, &mut loaded_model, &envelope, &payload),
        };
        write_frame(&mut writer, &response, &[])?;
    }
    Ok(())
}

fn handle_request(
    config: &EngineConfig,
    loaded_model: &mut Option<String>,
    envelope: &RequestEnvelope,
    payload: &[u8],
) -> ResponseEnvelope {
    let id = envelope.id;
    match &envelope.request {
        Request::Load { model } => match config.probe() {
            Ok(()) => {
                *loaded_model = Some(model.clone());
                ResponseEnvelope::new(
                    id,
                    Response::Ok {
                        result: ResultBody::Loaded {
                            model: model.clone(),
                        },
                    },
                )
            }
            Err(message) => ResponseEnvelope::new(
                id,
                Response::Error {
                    code: "worker_probe_failed".to_owned(),
                    message,
                },
            ),
        },
        Request::Unload { model } => {
            *loaded_model = None;
            ResponseEnvelope::new(
                id,
                Response::Ok {
                    result: ResultBody::Unloaded {
                        model: model.clone(),
                    },
                },
            )
        }
        Request::Infer {
            operation: Operation::DiarizeAudio,
            input,
            ..
        } => {
            if loaded_model.is_none() {
                return ResponseEnvelope::new(
                    id,
                    Response::Error {
                        code: "model_not_loaded".to_owned(),
                        message: "diarization model has not been loaded".to_owned(),
                    },
                );
            }
            if input.media_type.as_deref() != Some(PCM_MEDIA_TYPE) {
                return ResponseEnvelope::new(
                    id,
                    Response::Error {
                        code: "invalid_input".to_owned(),
                        message: format!(
                            "diarize_audio requires media_type `{PCM_MEDIA_TYPE}`, got {:?}",
                            input.media_type
                        ),
                    },
                );
            }
            if input.sample_rate != Some(EXPECTED_RATE) {
                return ResponseEnvelope::new(
                    id,
                    Response::Error {
                        code: "invalid_input".to_owned(),
                        message: format!(
                            "diarize_audio requires {EXPECTED_RATE} Hz mono PCM, got {:?}",
                            input.sample_rate
                        ),
                    },
                );
            }
            if !payload.len().is_multiple_of(4) {
                return ResponseEnvelope::new(
                    id,
                    Response::Error {
                        code: "invalid_input".to_owned(),
                        message: "f32le PCM payload length is not a multiple of 4 bytes".to_owned(),
                    },
                );
            }
            let samples: Vec<f32> = payload
                .as_chunks::<4>()
                .0
                .iter()
                .map(|bytes| f32::from_le_bytes(*bytes))
                .collect();
            match config.diarize_pcm(&samples) {
                Ok(turns) => ResponseEnvelope::new(
                    id,
                    Response::Ok {
                        result: ResultBody::SpeakerTurns { turns },
                    },
                ),
                Err(message) => ResponseEnvelope::new(
                    id,
                    Response::Error {
                        code: "inference_failed".to_owned(),
                        message,
                    },
                ),
            }
        }
        Request::Infer { operation, .. } => ResponseEnvelope::new(
            id,
            Response::Error {
                code: "unsupported_operation".to_owned(),
                message: format!("diarization worker does not support `{operation}`"),
            },
        ),
        Request::Health | Request::Models => ResponseEnvelope::new(
            id,
            Response::Error {
                code: "unsupported_operation".to_owned(),
                message: "control requests are served by the broker".to_owned(),
            },
        ),
    }
}

/// Parses `sherpa-onnx-offline-speaker-diarization` stdout lines of the form
/// `1.583 -- 3.406 speaker_00`, renumbering speakers deterministically by order
/// of first appearance (`SPEAKER_00`, `SPEAKER_01`, ...), discarding any scores
/// or metadata, and refusing non-anonymous labels.
#[allow(clippy::cast_sign_loss)]
fn parse_diarization_stdout(stdout: &str) -> Result<Vec<SpeakerTurn>, String> {
    let mut raw_turns: Vec<(u64, u64, String)> = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        let Some((start_str, rest)) = trimmed.split_once(" -- ") else {
            continue;
        };
        let mut parts = rest.split_whitespace();
        let Some(end_str) = parts.next() else {
            continue;
        };
        let Some(raw_label) = parts.next() else {
            continue;
        };
        let Ok(start_secs) = start_str.trim().parse::<f64>() else {
            continue;
        };
        let Ok(end_secs) = end_str.trim().parse::<f64>() else {
            continue;
        };
        if !start_secs.is_finite() || !end_secs.is_finite() || start_secs < 0.0 {
            continue;
        }
        let start_ms = (start_secs * 1_000.0).round() as u64;
        let end_ms = (end_secs * 1_000.0).round() as u64;
        if end_ms <= start_ms {
            continue;
        }
        let canonical = normalize_anonymous_label(raw_label)?;
        raw_turns.push((start_ms, end_ms, canonical));
    }

    raw_turns.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    // Renumber deterministically by order of first appearance so identical audio
    // always receives `SPEAKER_00` first, `SPEAKER_01` second, etc.
    let mut remap: HashMap<String, String> = HashMap::new();
    let mut out = Vec::with_capacity(raw_turns.len());
    for (start_ms, end_ms, raw_label) in raw_turns {
        let next_idx = remap.len();
        let speaker = remap
            .entry(raw_label)
            .or_insert_with(|| format!("SPEAKER_{next_idx:02}"))
            .clone();
        out.push(SpeakerTurn {
            start_ms,
            end_ms,
            speaker,
        });
    }
    Ok(out)
}

/// Accepts strictly anonymous `speaker_<digits>` or `SPEAKER_<digits>` labels
/// and refuses anything else (including any human name).
fn normalize_anonymous_label(raw: &str) -> Result<String, String> {
    let upper = raw.trim().to_ascii_uppercase();
    let Some(suffix) = upper.strip_prefix("SPEAKER_") else {
        return Err(format!(
            "diarization engine emitted non-anonymous speaker label `{raw}`"
        ));
    };
    if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "diarization engine emitted invalid speaker label `{raw}`"
        ));
    }
    Ok(upper)
}

fn write_pcm16_wav(path: &Path, samples: &[f32], sample_rate: u32) -> Result<(), String> {
    let data_len = (samples.len() * 2) as u32;
    let riff_len = 36_u32.saturating_add(data_len);
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1_u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2_u16.to_le_bytes()); // block align
    out.extend_from_slice(&16_u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for &sample in samples {
        let clamped = sample.clamp(-1.0, 1.0);
        let quantized = (clamped * 32767.0).round() as i16;
        out.extend_from_slice(&quantized.to_le_bytes());
    }
    std::fs::write(path, out).map_err(|e| format!("writing {}: {e}", path.display()))
}

struct PackRequest {
    segmentation: PathBuf,
    embedding: PathBuf,
    engine: PathBuf,
    runtime_dlls: Vec<PathBuf>,
    out: PathBuf,
    id: String,
    cluster_threshold: String,
    min_duration_on: String,
    min_duration_off: String,
    estimated_bytes: u64,
    threads: Option<usize>,
}

fn pack(req: &PackRequest) -> Result<(), Box<dyn std::error::Error>> {
    let bin_dir = req.out.join("bin");
    let models_dir = req.out.join("models");
    std::fs::create_dir_all(&bin_dir)?;
    std::fs::create_dir_all(&models_dir)?;

    let worker_src = std::env::current_exe()?;
    let worker_name = worker_src
        .file_name()
        .ok_or("worker executable has no filename")?;
    let worker_dst = bin_dir.join(worker_name);
    std::fs::copy(&worker_src, &worker_dst)?;

    let engine_name = req
        .engine
        .file_name()
        .ok_or("diarization engine has no filename")?;
    let engine_dst = bin_dir.join(engine_name);
    std::fs::copy(&req.engine, &engine_dst)?;

    let mut runtime_rel = Vec::new();
    for dll in &req.runtime_dlls {
        let name = dll.file_name().ok_or("runtime DLL has no filename")?;
        let dst = bin_dir.join(name);
        std::fs::copy(dll, &dst)?;
        runtime_rel.push((format!("bin/{}", name.to_string_lossy()), dst));
    }

    let seg_dst = models_dir.join("segmentation.onnx");
    let emb_dst = models_dir.join("embedding.onnx");
    std::fs::copy(&req.segmentation, &seg_dst)?;
    std::fs::copy(&req.embedding, &emb_dst)?;

    let seg_hash = sha256_file(&seg_dst)?;
    let emb_hash = sha256_file(&emb_dst)?;
    let mut rev_hasher = Sha256::new();
    rev_hasher.update(format!(
        "{seg_hash}:{emb_hash}:{}:{}:{}",
        req.cluster_threshold, req.min_duration_on, req.min_duration_off
    ));
    let revision = format!("{:x}", rev_hasher.finalize());

    let worker_rel = format!("bin/{}", worker_name.to_string_lossy());
    let engine_rel = format!("bin/{}", engine_name.to_string_lossy());
    let mut artifacts = vec![
        Artifact {
            role: "worker".to_owned(),
            path: PathBuf::from(&worker_rel),
            sha256: sha256_file(&worker_dst)?,
        },
        Artifact {
            role: "native_worker".to_owned(),
            path: PathBuf::from(&engine_rel),
            sha256: sha256_file(&engine_dst)?,
        },
        Artifact {
            role: "segmentation".to_owned(),
            path: PathBuf::from("models/segmentation.onnx"),
            sha256: seg_hash,
        },
        Artifact {
            role: "embedding".to_owned(),
            path: PathBuf::from("models/embedding.onnx"),
            sha256: emb_hash,
        },
    ];
    for (rel, path) in runtime_rel {
        artifacts.push(Artifact {
            role: "runtime".to_owned(),
            path: PathBuf::from(rel),
            sha256: sha256_file(&path)?,
        });
    }
    artifacts.sort_by(|a, b| a.path.cmp(&b.path));

    let mut worker_args = vec![
        "serve".to_owned(),
        "--engine".to_owned(),
        engine_rel,
        "--segmentation".to_owned(),
        "models/segmentation.onnx".to_owned(),
        "--embedding".to_owned(),
        "models/embedding.onnx".to_owned(),
        "--runtime-dir".to_owned(),
        "bin".to_owned(),
        "--cluster-threshold".to_owned(),
        req.cluster_threshold.clone(),
        "--min-duration-on".to_owned(),
        req.min_duration_on.clone(),
        "--min-duration-off".to_owned(),
        req.min_duration_off.clone(),
    ];
    if let Some(t) = req.threads {
        worker_args.push("--threads".to_owned());
        worker_args.push(t.to_string());
    }

    let manifest = ModelManifest {
        schema_version: MANIFEST_VERSION,
        id: req.id.clone(),
        revision,
        provider: "sherpa-onnx/pyannote+wespeaker".to_owned(),
        license: "MIT / Apache-2.0 / CC-BY-4.0".to_owned(),
        runtime: RuntimeKind::NativeCpu,
        worker: PathBuf::from(worker_rel),
        worker_args,
        operations: vec![Operation::DiarizeAudio],
        estimated_vram_bytes: req.estimated_bytes,
        artifacts,
    };
    let manifest_path = req.out.join("manifest.json");
    std::fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest)?)?;
    Ok(())
}

/// Deterministic fixture engine mirroring `sherpa-onnx-offline-speaker-diarization`
/// stdout format for model-free broker integration tests.
#[allow(clippy::cast_precision_loss)]
fn diarize_fixture(arguments: &[OsString]) -> Result<(), Box<dyn std::error::Error>> {
    let wav_arg = arguments
        .iter()
        .rev()
        .find(|arg| !arg.to_string_lossy().starts_with('-'))
        .ok_or("fixture expected wav path argument")?;
    let bytes = std::fs::read(Path::new(wav_arg))?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" {
        return Err("fixture received invalid WAV".into());
    }
    let data_bytes = bytes.len().saturating_sub(44);
    let duration_secs = (data_bytes as f64) / (2.0 * f64::from(EXPECTED_RATE));
    println!("Started");
    if duration_secs >= 2.0 {
        // Deliberately emit speaker_02 before speaker_00 so tests prove
        // deterministic first-appearance renumbering into SPEAKER_00 / SPEAKER_01.
        println!("0.200 -- 1.800 speaker_02");
        println!("2.000 -- {:.3} speaker_00", duration_secs.min(4.0));
    }
    Ok(())
}

fn resolve_pack_path(
    pack_root: &Path,
    relative: &Path,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if relative.is_absolute() {
        return Err(format!("pack path must be relative: {}", relative.display()).into());
    }
    let joined = pack_root.join(relative);
    let canonical = joined.canonicalize().map_err(|error| {
        format!(
            "resolving pack path {} under {}: {error}",
            relative.display(),
            pack_root.display()
        )
    })?;
    if !canonical.starts_with(pack_root) {
        return Err(format!("pack path escapes pack root: {}", relative.display()).into());
    }
    Ok(canonical)
}

fn sha256_file(path: &Path) -> Result<String, std::io::Error> {
    let bytes = std::fs::read(path)?;
    Ok(format!("{:x}", Sha256::digest(&bytes)))
}

#[cfg(target_os = "windows")]
fn hide_console_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(target_os = "windows"))]
fn hide_console_window(_command: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sherpa_stdout_and_renumbers_by_first_appearance() {
        let stdout = "\
OfflineSpeakerDiarizationConfig(...)\n\
Started\n\
5.000 -- 8.250 speaker_01\n\
0.500 -- 2.100 speaker_03\n\
2.500 -- 4.900 speaker_03\n\
9.000 -- 10.000 speaker_01\n";
        let turns = parse_diarization_stdout(stdout).expect("parse");
        assert_eq!(
            turns,
            vec![
                SpeakerTurn {
                    start_ms: 500,
                    end_ms: 2_100,
                    speaker: "SPEAKER_00".to_owned(),
                },
                SpeakerTurn {
                    start_ms: 2_500,
                    end_ms: 4_900,
                    speaker: "SPEAKER_00".to_owned(),
                },
                SpeakerTurn {
                    start_ms: 5_000,
                    end_ms: 8_250,
                    speaker: "SPEAKER_01".to_owned(),
                },
                SpeakerTurn {
                    start_ms: 9_000,
                    end_ms: 10_000,
                    speaker: "SPEAKER_01".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn refuses_non_anonymous_speaker_labels() {
        let err = parse_diarization_stdout("0.500 -- 2.000 Officer_Smith\n").unwrap_err();
        assert!(err.contains("non-anonymous"));
    }
}
