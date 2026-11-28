//! Evidence protocol worker for native CPU non-speech acoustic event tagging.
//!
//! Serves `Operation::TagAudioEvents` on CPU by dynamically loading the
//! pack-local `onnxruntime.dll` through safe-Rust `ort` (`load-dynamic`) and
//! running a pinned AudioSet/CED-Small ONNX classifier over overlapping 16 kHz
//! mono PCM windows.
//!
//! Only a curated defense-triage acoustic taxonomy (`siren`,
//! `gunshot_or_explosion`, `shouting_or_screaming`, `glass_breaking`, `alarm`,
//! `crying`, `dog_barking`) is emitted, merged into contiguous intervals on the
//! original timeline.

use std::collections::BTreeMap;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};
use evidence_trt::frame::{read_frame, write_frame};
use evidence_trt::manifest::{Artifact, MANIFEST_VERSION};
use evidence_trt::{
    AcousticEvent, ModelManifest, Operation, Request, RequestEnvelope, Response, ResponseEnvelope,
    ResultBody, RuntimeKind,
};
use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use sha2::{Digest, Sha256};

/// Installed pack identifier frontends prefer for acoustic event tagging.
pub const DEFAULT_ACOUSTIC_MODEL_ID: &str = "acoustic-events";
/// Conservative resident-memory estimate (512 MiB) for CPU RAM admission.
const DEFAULT_RESIDENT_BYTES: u64 = 512 * 1024 * 1024;
/// Sample rate expected by CED-Small / AudioSet models.
const EXPECTED_RATE: u32 = 16_000;
/// Media type of the broker's PCM payload.
const PCM_MEDIA_TYPE: &str = "audio/x-f32le";
/// Window length in samples (2.0 seconds at 16 kHz).
const WINDOW_SAMPLES: usize = 32_000;
/// Window hop in samples (1.0 second at 16 kHz).
const HOP_SAMPLES: usize = 16_000;
/// Floor confidence emitted by the worker (adapters may apply a stricter cut).
const WORKER_FLOOR_CONFIDENCE: f32 = 0.25;
/// Maximum gap between adjacent detections of the same label before merging.
const MERGE_GAP_MS: u64 = 1_500;

#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: WorkerCommand,
}

#[derive(Debug, Subcommand)]
enum WorkerCommand {
    /// Serve `TagAudioEvents` over the Evidence framed stdio protocol.
    Serve {
        /// AudioSet/CED ONNX graph (`model/ced_small_int8.onnx`), relative to pack root.
        #[arg(long)]
        model: PathBuf,
        /// JSON array of class label strings matching the model's output dimension.
        #[arg(long)]
        labels: PathBuf,
        /// Pack-local ONNX Runtime dynamic library (`bin/onnxruntime.dll`).
        #[arg(long)]
        ort_dll: PathBuf,
        /// Intra-op CPU threads; defaults to `min(cpus, 8)`.
        #[arg(long)]
        threads: Option<usize>,
    },
    /// Assemble a checksummed `acoustic-events` model pack.
    Pack {
        /// Path to the ONNX classifier file.
        #[arg(long)]
        model: PathBuf,
        /// Path to the JSON class-label array.
        #[arg(long)]
        labels: PathBuf,
        /// Runtime DLLs to ship inside `bin/` (must include `onnxruntime.dll`).
        #[arg(long)]
        runtime_dll: Vec<PathBuf>,
        /// Pack directory to create.
        #[arg(long)]
        out: PathBuf,
        /// Stable model identifier.
        #[arg(long, default_value = DEFAULT_ACOUSTIC_MODEL_ID)]
        id: String,
        /// Upstream revision tag stamped onto the pack.
        #[arg(long, default_value = "ced-small-audioset-v1")]
        revision: String,
        /// CPU RAM admission estimate in bytes.
        #[arg(long, default_value_t = DEFAULT_RESIDENT_BYTES)]
        estimated_bytes: u64,
        /// Optional thread count pinned in `worker_args`.
        #[arg(long)]
        threads: Option<usize>,
    },
    /// Deterministic fixture worker for model-free broker integration tests.
    #[command(hide = true)]
    Fixture,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("evidence-trt-acoustic-worker: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        WorkerCommand::Serve {
            model,
            labels,
            ort_dll,
            threads,
        } => serve(&model, &labels, &ort_dll, threads),
        WorkerCommand::Pack {
            model,
            labels,
            runtime_dll,
            out,
            id,
            revision,
            estimated_bytes,
            threads,
        } => pack(
            &model,
            &labels,
            &runtime_dll,
            &out,
            &id,
            &revision,
            estimated_bytes,
            threads,
        ),
        WorkerCommand::Fixture => serve_fixture(),
    }
}

struct AcousticState {
    model_path: PathBuf,
    labels_path: PathBuf,
    ort_dll: PathBuf,
    threads: usize,
    env: Option<Environment>,
    session: Option<Session>,
    labels: Vec<String>,
}

impl AcousticState {
    fn new(model: &Path, labels: &Path, ort_dll: &Path, threads: Option<usize>) -> Self {
        let default_threads = std::thread::available_parallelism()
            .map_or(4, std::num::NonZeroUsize::get)
            .min(8);
        Self {
            model_path: model.to_path_buf(),
            labels_path: labels.to_path_buf(),
            ort_dll: ort_dll.to_path_buf(),
            threads: threads.unwrap_or(default_threads).max(1),
            env: None,
            session: None,
            labels: Vec::new(),
        }
    }

    fn ensure_loaded(&mut self) -> Result<(), String> {
        if self.session.is_some() {
            return Ok(());
        }
        if self.env.is_none() {
            let env = ort::init_from(&self.ort_dll)
                .map_err(|error| {
                    format!(
                        "could not load ONNX Runtime from {}: {error}",
                        self.ort_dll.display()
                    )
                })?
                .build()
                .map_err(|error| format!("building ONNX Runtime environment: {error}"))?;
            self.env = Some(env);
        }
        let env = self
            .env
            .as_ref()
            .ok_or_else(|| "ONNX Runtime environment was not initialized".to_owned())?;
        let labels_bytes = std::fs::read(&self.labels_path)
            .map_err(|error| format!("could not read {}: {error}", self.labels_path.display()))?;
        let labels: Vec<String> = serde_json::from_slice(&labels_bytes).map_err(|error| {
            format!(
                "invalid labels JSON {}: {error}",
                self.labels_path.display()
            )
        })?;
        let session = Session::builder(env)
            .map_err(|e| format!("ORT session builder: {e}"))?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|e| format!("ORT optimization level: {e}"))?
            .with_intra_threads(self.threads)
            .map_err(|e| format!("ORT threads: {e}"))?
            .commit_from_file(&self.model_path)
            .map_err(|e| format!("loading {}: {e}", self.model_path.display()))?;
        self.labels = labels;
        self.session = Some(session);
        Ok(())
    }

    fn unload(&mut self) {
        self.session = None;
    }

    fn tag_pcm(&mut self, samples: &[f32]) -> Result<Vec<AcousticEvent>, String> {
        self.ensure_loaded()?;
        let session = self
            .session
            .as_mut()
            .ok_or_else(|| "acoustic session was not loaded".to_owned())?;
        if samples.is_empty() {
            return Ok(Vec::new());
        }
        let mut raw_hits: Vec<AcousticEvent> = Vec::new();
        let mut offset = 0usize;
        while offset < samples.len() {
            let end = (offset + WINDOW_SAMPLES).min(samples.len());
            let mut window = vec![0.0_f32; WINDOW_SAMPLES];
            let slice = &samples[offset..end];
            window[..slice.len()].copy_from_slice(slice);

            let input = Tensor::<f32>::from_array(([1usize, WINDOW_SAMPLES], window))
                .map_err(|e| format!("creating acoustic input tensor: {e}"))?;
            let outputs = session
                .run(ort::inputs![input])
                .map_err(|e| format!("running acoustic ONNX inference: {e}"))?;
            let (_, scores) = outputs[0]
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("extracting acoustic output tensor: {e}"))?;

            let start_ms = (offset as u64).saturating_mul(1000) / u64::from(EXPECTED_RATE);
            let end_ms = (end as u64).saturating_mul(1000) / u64::from(EXPECTED_RATE);
            let mut best_by_category: BTreeMap<&'static str, f32> = BTreeMap::new();
            for (idx, &raw_val) in scores.iter().enumerate() {
                let Some(raw_label) = self.labels.get(idx) else {
                    continue;
                };
                let Some(category) = map_triage_category(raw_label) else {
                    continue;
                };
                let prob = if (0.0..=1.0).contains(&raw_val) {
                    raw_val
                } else {
                    1.0 / (1.0 + (-raw_val).exp())
                };
                if prob.is_finite() && prob >= WORKER_FLOOR_CONFIDENCE {
                    let entry = best_by_category.entry(category).or_insert(0.0);
                    if prob > *entry {
                        *entry = prob;
                    }
                }
            }
            for (category, confidence) in best_by_category {
                raw_hits.push(AcousticEvent {
                    start_ms,
                    end_ms,
                    label: category.to_owned(),
                    confidence,
                });
            }
            if end == samples.len() {
                break;
            }
            offset += HOP_SAMPLES;
        }
        Ok(merge_acoustic_events(raw_hits))
    }
}

/// Maps raw AudioSet label strings to the curated defense-triage taxonomy.
fn map_triage_category(raw_label: &str) -> Option<&'static str> {
    let lower = raw_label.to_ascii_lowercase();
    if lower.contains("siren") || lower.contains("police car") || lower.contains("ambulance") {
        Some("siren")
    } else if lower.contains("gunshot")
        || lower.contains("gunfire")
        || lower.contains("explosion")
        || lower.contains("boom")
    {
        Some("gunshot_or_explosion")
    } else if lower.contains("scream") || lower.contains("shout") || lower.contains("yell") {
        Some("shouting_or_screaming")
    } else if lower.contains("shatter") || lower.contains("glass") {
        Some("glass_breaking")
    } else if lower.contains("alarm") || lower.contains("smoke detector") {
        Some("alarm")
    } else if lower.contains("crying") || lower.contains("sobbing") {
        Some("crying")
    } else if lower.contains("bark") || lower.contains("dog") {
        Some("dog_barking")
    } else {
        None
    }
}

/// Merges overlapping or closely adjacent windows sharing the same event label.
fn merge_acoustic_events(mut events: Vec<AcousticEvent>) -> Vec<AcousticEvent> {
    events.sort_by(|a, b| {
        a.label
            .cmp(&b.label)
            .then_with(|| a.start_ms.cmp(&b.start_ms))
            .then_with(|| a.end_ms.cmp(&b.end_ms))
    });
    let mut merged: Vec<AcousticEvent> = Vec::new();
    for event in events {
        if let Some(last) = merged.last_mut()
            && last.label == event.label
            && event.start_ms <= last.end_ms.saturating_add(MERGE_GAP_MS)
        {
            last.end_ms = last.end_ms.max(event.end_ms);
            last.confidence = last.confidence.max(event.confidence);
            continue;
        }
        merged.push(event);
    }
    merged.sort_by(|a, b| {
        a.start_ms
            .cmp(&b.start_ms)
            .then_with(|| a.end_ms.cmp(&b.end_ms))
            .then_with(|| a.label.cmp(&b.label))
    });
    merged
}

fn decode_f32_pcm(payload: &[u8]) -> Result<Vec<f32>, String> {
    if !payload.len().is_multiple_of(4) {
        return Err(format!(
            "PCM f32le payload length {} is not a multiple of 4",
            payload.len()
        ));
    }
    let mut samples = Vec::with_capacity(payload.len() / 4);
    for &chunk in payload.as_chunks::<4>().0 {
        let value = f32::from_le_bytes(chunk);
        samples.push(if value.is_finite() { value } else { 0.0 });
    }
    Ok(samples)
}

fn serve(
    model: &Path,
    labels: &Path,
    ort_dll: &Path,
    threads: Option<usize>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut state = AcousticState::new(model, labels, ort_dll, threads);
    let mut stdin = std::io::stdin().lock();
    let mut stdout = BufWriter::new(std::io::stdout().lock());

    loop {
        let Some((envelope, payload)) = read_frame::<_, RequestEnvelope>(&mut stdin)? else {
            return Ok(());
        };
        envelope.validate()?;
        let response = match envelope.request {
            Request::Health => Response::Ok {
                result: ResultBody::Health(evidence_trt::Health {
                    ready: true,
                    gpu: "cpu".to_owned(),
                    tensorrt_version: "onnxruntime-cpu".to_owned(),
                    tensorrt_llm_version: None,
                }),
            },
            Request::Load { model } => match state.ensure_loaded() {
                Ok(()) => Response::Ok {
                    result: ResultBody::Loaded { model },
                },
                Err(message) => Response::Error {
                    code: "worker_load_failed".to_owned(),
                    message,
                },
            },
            Request::Unload { model } => {
                state.unload();
                Response::Ok {
                    result: ResultBody::Unloaded { model },
                }
            }
            Request::Infer {
                operation: Operation::TagAudioEvents,
                input,
                ..
            } => {
                if input.media_type.as_deref() != Some(PCM_MEDIA_TYPE)
                    || input.sample_rate != Some(EXPECTED_RATE)
                {
                    Response::Error {
                        code: "invalid_input".to_owned(),
                        message: format!(
                            "TagAudioEvents requires {PCM_MEDIA_TYPE} at {EXPECTED_RATE} Hz"
                        ),
                    }
                } else {
                    match decode_f32_pcm(&payload).and_then(|samples| state.tag_pcm(&samples)) {
                        Ok(events) => Response::Ok {
                            result: ResultBody::AcousticEvents { events },
                        },
                        Err(message) => Response::Error {
                            code: "inference_failed".to_owned(),
                            message,
                        },
                    }
                }
            }
            _ => Response::Error {
                code: "unsupported_operation".to_owned(),
                message: "acoustic worker only serves TagAudioEvents".to_owned(),
            },
        };
        write_frame(
            &mut stdout,
            &ResponseEnvelope::new(envelope.id, response),
            &[],
        )?;
    }
}

fn serve_fixture() -> Result<(), Box<dyn std::error::Error>> {
    let mut stdin = std::io::stdin().lock();
    let mut stdout = BufWriter::new(std::io::stdout().lock());
    loop {
        let Some((envelope, payload)) = read_frame::<_, RequestEnvelope>(&mut stdin)? else {
            return Ok(());
        };
        envelope.validate()?;
        let response = match envelope.request {
            Request::Health => Response::Ok {
                result: ResultBody::Health(evidence_trt::Health {
                    ready: true,
                    gpu: "fixture".to_owned(),
                    tensorrt_version: "fixture".to_owned(),
                    tensorrt_llm_version: None,
                }),
            },
            Request::Load { model } => Response::Ok {
                result: ResultBody::Loaded { model },
            },
            Request::Unload { model } => Response::Ok {
                result: ResultBody::Unloaded { model },
            },
            Request::Infer {
                operation: Operation::TagAudioEvents,
                ..
            } => {
                let samples = decode_f32_pcm(&payload).unwrap_or_default();
                let duration_ms =
                    (samples.len() as u64).saturating_mul(1000) / u64::from(EXPECTED_RATE);
                let peak = samples.iter().fold(0.0_f32, |acc, &s| acc.max(s.abs()));
                let events = if peak > 0.05 && duration_ms >= 500 {
                    vec![AcousticEvent {
                        start_ms: 0,
                        end_ms: duration_ms.min(2_000),
                        label: "siren".to_owned(),
                        confidence: 0.88,
                    }]
                } else {
                    Vec::new()
                };
                Response::Ok {
                    result: ResultBody::AcousticEvents { events },
                }
            }
            _ => Response::Error {
                code: "unsupported_operation".to_owned(),
                message: "acoustic fixture only serves TagAudioEvents".to_owned(),
            },
        };
        write_frame(
            &mut stdout,
            &ResponseEnvelope::new(envelope.id, response),
            &[],
        )?;
    }
}

#[allow(clippy::too_many_arguments)]
fn pack(
    model: &Path,
    labels: &Path,
    runtime_dlls: &[PathBuf],
    out: &Path,
    id: &str,
    revision: &str,
    estimated_bytes: u64,
    threads: Option<usize>,
) -> Result<(), Box<dyn std::error::Error>> {
    let bin_dir = out.join("bin");
    let model_dir = out.join("model");
    std::fs::create_dir_all(&bin_dir)?;
    std::fs::create_dir_all(&model_dir)?;

    let worker_name = if cfg!(windows) {
        "evidence-trt-acoustic-worker.exe"
    } else {
        "evidence-trt-acoustic-worker"
    };
    let current_exe = std::env::current_exe()?;
    std::fs::copy(&current_exe, bin_dir.join(worker_name))?;

    let mut artifacts = Vec::new();
    let model_name = model
        .file_name()
        .ok_or("model path has no filename")?
        .to_string_lossy()
        .into_owned();
    let model_rel = format!("model/{model_name}");
    std::fs::copy(model, out.join(&model_rel))?;
    artifacts.push(hashed_artifact("model", &model_rel, &out.join(&model_rel))?);

    let labels_rel = "model/labels.json";
    std::fs::copy(labels, out.join(labels_rel))?;
    artifacts.push(hashed_artifact(
        "labels",
        labels_rel,
        &out.join(labels_rel),
    )?);

    let mut ort_rel = None;
    for dll in runtime_dlls {
        let name = dll
            .file_name()
            .ok_or("runtime DLL has no filename")?
            .to_string_lossy()
            .into_owned();
        let rel = format!("bin/{name}");
        std::fs::copy(dll, out.join(&rel))?;
        if name.eq_ignore_ascii_case("onnxruntime.dll") || name.starts_with("libonnxruntime.") {
            ort_rel = Some(rel.clone());
        }
        artifacts.push(hashed_artifact("runtime", &rel, &out.join(&rel))?);
    }
    let ort_dll = ort_rel.ok_or("runtime_dll must include onnxruntime.dll")?;

    let mut worker_args = vec![
        "serve".to_owned(),
        "--model".to_owned(),
        model_rel,
        "--labels".to_owned(),
        labels_rel.to_owned(),
        "--ort-dll".to_owned(),
        ort_dll,
    ];
    if let Some(count) = threads {
        worker_args.push("--threads".to_owned());
        worker_args.push(count.to_string());
    }

    let worker_rel = format!("bin/{worker_name}");
    artifacts.push(hashed_artifact(
        "worker",
        &worker_rel,
        &out.join(&worker_rel),
    )?);

    let manifest = ModelManifest {
        schema_version: MANIFEST_VERSION,
        id: id.to_owned(),
        revision: revision.to_owned(),
        provider: "onnxruntime/ced-small-audioset".to_owned(),
        license: "Apache-2.0".to_owned(),
        runtime: RuntimeKind::NativeCpu,
        operations: vec![Operation::TagAudioEvents],
        estimated_vram_bytes: estimated_bytes,
        worker: PathBuf::from(worker_rel),
        worker_args,
        artifacts,
    };
    std::fs::write(
        out.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    Ok(())
}

fn hashed_artifact(role: &str, rel: &str, path: &Path) -> Result<Artifact, std::io::Error> {
    let bytes = std::fs::read(path)?;
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    Ok(Artifact {
        role: role.to_owned(),
        path: PathBuf::from(rel),
        sha256,
    })
}
