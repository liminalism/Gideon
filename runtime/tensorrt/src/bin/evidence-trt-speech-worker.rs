//! Evidence protocol worker for native `sherpa-onnx` speech recognition.
//!
//! The default `transcribe_audio` pack is NVIDIA `parakeet-tdt-0.6b-v3` (int8
//! ONNX, 25 European languages including English and Spanish), served on CPU
//! by bridging the framed `evidence.trt` protocol to the pack's prebuilt
//! `sherpa-onnx-offline` native binary. Because the native engine runs in an
//! isolated child process, Gideon stays `unsafe_code = "forbid"` with zero
//! Python runtime and zero C-runtime linking conflicts.
//!
//! Long recordings are split at low-energy silence troughs into 15-20 s chunks
//! (per the `parakeet-tdt-0.6b-v3` model card, which warns against whole-clip
//! decoding and fixed-window cuts), quiet chunks are gain-normalized above a
//! silence floor to avoid frontend underflow, and every chunk is decoded in a
//! single `sherpa-onnx-offline` invocation so the 640 MB ONNX graphs load once
//! per recording. Returned segments carry exact word timings shifted back to
//! the original PCM timeline, with `confidence: None` and `speaker: None`.

use std::ffi::OsString;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use clap::{Parser, Subcommand, ValueEnum};
use evidence_trt::frame::{read_frame, write_frame};
use evidence_trt::manifest::{Artifact, MANIFEST_VERSION};
use evidence_trt::{
    ModelManifest, Operation, Request, RequestEnvelope, Response, ResponseEnvelope, ResultBody,
    RuntimeKind, TranscriptSegment, TranscriptWord,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// Installed pack identifier the adapters and GUI prefer for speech.
pub const DEFAULT_SPEECH_MODEL_ID: &str = "parakeet-tdt-0.6b-v3";
/// Conservative resident-memory estimate (2 GiB) used for CPU RAM admission.
const DEFAULT_RESIDENT_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Sample rate the audio adapter sends and Parakeet expects.
const EXPECTED_RATE: u32 = 16_000;
/// Media type of the broker's PCM payload.
const PCM_MEDIA_TYPE: &str = "audio/x-f32le";

/// Target chunk bounds for silence-aware splitting (in samples at 16 kHz).
const MIN_SPLIT_SECS: usize = 12;
const TARGET_MAX_SECS: usize = 20;
const HARD_MAX_SECS: usize = 25;
const RMS_WINDOW_MS: usize = 200;
/// Peak amplitude below which a chunk is treated as silence and left unboosted.
const SILENCE_PEAK_FLOOR: f32 = 0.0056; // ~ -45 dBFS
/// Target peak amplitude for quiet non-silent chunks (~ -3 dBFS).
const NORMALIZE_TARGET_PEAK: f32 = 0.70;
/// Only boost chunks quieter than this peak (~ -12 dBFS).
const NORMALIZE_TRIGGER_PEAK: f32 = 0.25;
/// Pause gap (ms) inside a chunk that starts a new transcript segment.
const SEGMENT_PAUSE_GAP_MS: u64 = 1_000;

#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: WorkerCommand,
}

/// Backend model family handled by `sherpa-onnx-offline`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
enum SpeechModelKind {
    /// NVIDIA Parakeet TDT (`--model-type=nemo_transducer`), 25 European languages including Spanish.
    #[default]
    NemoTransducer,
    /// OpenAI Whisper ONNX (`--whisper-encoder` / `--whisper-decoder`), 99 languages.
    Whisper,
}

#[derive(Debug, Subcommand)]
enum WorkerCommand {
    /// Bridge the Evidence framed protocol to the pack's `sherpa-onnx-offline` binary.
    Serve {
        /// Model family (`nemo-transducer` for Parakeet v3, `whisper` for multilingual Whisper ONNX).
        #[arg(long, value_enum, default_value_t = SpeechModelKind::NemoTransducer)]
        model_kind: SpeechModelKind,
        /// Native `sherpa-onnx-offline` executable, relative to the pack.
        #[arg(long)]
        engine: PathBuf,
        /// Encoder ONNX graph, relative to the pack.
        #[arg(long)]
        encoder: PathBuf,
        /// Decoder ONNX graph, relative to the pack.
        #[arg(long)]
        decoder: PathBuf,
        /// Transducer joiner ONNX graph (required for `nemo-transducer`, omitted for `whisper`).
        #[arg(long)]
        joiner: Option<PathBuf>,
        /// Token vocabulary file (`tokens.txt`), relative to the pack.
        #[arg(long)]
        tokens: PathBuf,
        /// App-local runtime directories prepended to the child PATH.
        #[arg(long)]
        runtime_dir: Vec<PathBuf>,
        /// CPU threads handed to `sherpa-onnx-offline`; defaults to `min(cpus, 8)`.
        #[arg(long)]
        threads: Option<usize>,
        /// Extra arguments inserted before the model flags (used by test fixtures).
        #[arg(long, allow_hyphen_values = true)]
        engine_arg: Vec<OsString>,
    },
    /// Assemble a checksummed speech model pack (Parakeet v3 or Whisper ONNX).
    Pack {
        /// Model family (`nemo-transducer` or `whisper`).
        #[arg(long, value_enum, default_value_t = SpeechModelKind::NemoTransducer)]
        model_kind: SpeechModelKind,
        /// Directory holding encoder/decoder/(joiner)/tokens ONNX files.
        #[arg(long)]
        model_dir: PathBuf,
        /// Prebuilt `sherpa-onnx-offline` executable.
        #[arg(long)]
        engine: PathBuf,
        /// Runtime DLLs to ship alongside the engine (for example `onnxruntime.dll`).
        #[arg(long)]
        runtime_dll: Vec<PathBuf>,
        /// Pack directory to create.
        #[arg(long)]
        out: PathBuf,
        /// Stable model identifier.
        #[arg(long, default_value = DEFAULT_SPEECH_MODEL_ID)]
        id: String,
        /// CPU RAM admission estimate in bytes.
        #[arg(long, default_value_t = DEFAULT_RESIDENT_BYTES)]
        estimated_bytes: u64,
        /// Optional thread count pinned in `worker_args`.
        #[arg(long)]
        threads: Option<usize>,
    },
    /// Internal engine fixture used by integration tests.
    #[command(hide = true)]
    SpeechFixture {
        /// Raw arguments passed by `serve`.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        arguments: Vec<OsString>,
    },
}

fn main() {
    if let Err(error) = run() {
        eprintln!("evidence-trt-speech-worker: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        WorkerCommand::Serve {
            model_kind,
            engine,
            encoder,
            decoder,
            joiner,
            tokens,
            runtime_dir,
            threads,
            engine_arg,
        } => serve(&EngineConfig::resolve(
            model_kind,
            &engine,
            &encoder,
            &decoder,
            joiner.as_deref(),
            &tokens,
            &runtime_dir,
            threads,
            engine_arg,
        )?),
        WorkerCommand::Pack {
            model_kind,
            model_dir,
            engine,
            runtime_dll,
            out,
            id,
            estimated_bytes,
            threads,
        } => pack(&PackRequest {
            model_kind,
            model_dir,
            engine,
            runtime_dlls: runtime_dll,
            out,
            id,
            estimated_bytes,
            threads,
        }),
        WorkerCommand::SpeechFixture { arguments } => speech_fixture(&arguments),
    }
}

#[derive(Debug)]
struct EngineConfig {
    model_kind: SpeechModelKind,
    engine: PathBuf,
    encoder: PathBuf,
    decoder: PathBuf,
    joiner: Option<PathBuf>,
    tokens: PathBuf,
    runtime_dirs: Vec<PathBuf>,
    threads: usize,
    engine_args: Vec<OsString>,
}

impl EngineConfig {
    #[allow(clippy::too_many_arguments)]
    fn resolve(
        model_kind: SpeechModelKind,
        engine: &Path,
        encoder: &Path,
        decoder: &Path,
        joiner: Option<&Path>,
        tokens: &Path,
        runtime_dirs: &[PathBuf],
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
        let resolved_joiner = match (model_kind, joiner) {
            (SpeechModelKind::NemoTransducer, Some(path)) => {
                Some(resolve_pack_path(&pack_root, path)?)
            }
            (SpeechModelKind::NemoTransducer, None) => {
                return Err("`--joiner` is required for `nemo-transducer` packs".into());
            }
            (SpeechModelKind::Whisper, Some(path)) => Some(resolve_pack_path(&pack_root, path)?),
            (SpeechModelKind::Whisper, None) => None,
        };
        Ok(Self {
            model_kind,
            engine: resolve_pack_path(&pack_root, engine)?,
            encoder: resolve_pack_path(&pack_root, encoder)?,
            decoder: resolve_pack_path(&pack_root, decoder)?,
            joiner: resolved_joiner,
            tokens: resolve_pack_path(&pack_root, tokens)?,
            runtime_dirs: resolved_dirs,
            threads: threads.unwrap_or(default_threads).max(1),
            engine_args,
        })
    }

    /// Runs `sherpa-onnx-offline` once over all WAV chunks and parses one JSON
    /// result per chunk.
    fn transcribe_batch(
        &self,
        wav_paths: &[PathBuf],
        language: Option<&str>,
    ) -> Result<Vec<SherpaOutput>, Box<dyn std::error::Error>> {
        let mut command = Command::new(&self.engine);
        command.args(&self.engine_args);
        match self.model_kind {
            SpeechModelKind::NemoTransducer => {
                let joiner = self
                    .joiner
                    .as_ref()
                    .ok_or("nemo-transducer requires --joiner")?;
                command
                    .arg("--model-type=nemo_transducer")
                    .arg(format!("--encoder={}", self.encoder.display()))
                    .arg(format!("--decoder={}", self.decoder.display()))
                    .arg(format!("--joiner={}", joiner.display()))
                    .arg(format!("--tokens={}", self.tokens.display()))
                    .arg("--decoding-method=greedy_search");
            }
            SpeechModelKind::Whisper => {
                command
                    .arg(format!("--whisper-encoder={}", self.encoder.display()))
                    .arg(format!("--whisper-decoder={}", self.decoder.display()))
                    .arg(format!("--tokens={}", self.tokens.display()))
                    .arg("--whisper-task=transcribe");
                if let Some(code) = normalized_whisper_language(language) {
                    command.arg(format!("--whisper-language={code}"));
                }
            }
        }
        command
            .arg("--provider=cpu")
            .arg(format!("--num-threads={}", self.threads))
            .args(wav_paths)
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
                "could not start sherpa-onnx engine {}: {error}",
                self.engine.display()
            )
        })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("no diagnostic on stderr");
            return Err(
                format!("sherpa-onnx engine failed with {}: {detail}", output.status).into(),
            );
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let mut parsed = parse_sherpa_json_lines(&stdout)?;
        if parsed.is_empty() {
            parsed = parse_sherpa_json_lines(&stderr)?;
        }
        if parsed.len() != wav_paths.len() {
            return Err(format!(
                "sherpa-onnx returned {} result(s) for {} audio chunk(s)",
                parsed.len(),
                wav_paths.len()
            )
            .into());
        }
        Ok(parsed)
    }
}

fn serve(config: &EngineConfig) -> Result<(), Box<dyn std::error::Error>> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = stdin.lock();
    let mut writer = BufWriter::new(stdout.lock());
    while let Some((envelope, payload)) = read_frame::<_, RequestEnvelope>(&mut reader)? {
        let response = dispatch(config, &envelope, &payload);
        write_frame(
            &mut writer,
            &ResponseEnvelope::new(envelope.id, response),
            &[],
        )?;
    }
    Ok(())
}

fn dispatch(config: &EngineConfig, envelope: &RequestEnvelope, payload: &[u8]) -> Response {
    if let Err(error) = envelope.validate() {
        return failure("incompatible_protocol", error);
    }
    match &envelope.request {
        Request::Load { model } => match probe(config) {
            Ok(()) => Response::Ok {
                result: ResultBody::Loaded {
                    model: model.clone(),
                },
            },
            Err(error) => failure("load_failure", error),
        },
        Request::Unload { model } => Response::Ok {
            result: ResultBody::Unloaded {
                model: model.clone(),
            },
        },
        Request::Infer {
            operation: Operation::TranscribeAudio,
            input,
            ..
        } => {
            let media_type = input.media_type.as_deref().unwrap_or_default();
            if media_type != PCM_MEDIA_TYPE {
                return failure(
                    "invalid_input",
                    format!("transcription requires {PCM_MEDIA_TYPE}, got `{media_type}`"),
                );
            }
            if input.channels.is_some_and(|channels| channels != 1) {
                return failure("invalid_input", "transcription requires mono PCM");
            }
            let rate = input.sample_rate.unwrap_or(EXPECTED_RATE);
            if rate != EXPECTED_RATE {
                return failure(
                    "invalid_input",
                    format!("transcription requires {EXPECTED_RATE} Hz PCM, got {rate} Hz"),
                );
            }
            if let Some(language) = input.language.as_deref() {
                match config.model_kind {
                    SpeechModelKind::NemoTransducer
                        if !is_supported_parakeet_v3_language(language) =>
                    {
                        return failure(
                            "unsupported_language",
                            format!(
                                "parakeet-tdt-0.6b-v3 supports 25 European languages including English and Spanish (or `auto`); `{language}` requires the optional `whisper-multilingual` pack"
                            ),
                        );
                    }
                    SpeechModelKind::Whisper if !is_valid_whisper_language_tag(language) => {
                        return failure(
                            "unsupported_language",
                            format!("unrecognized language tag `{language}` for whisper pack"),
                        );
                    }
                    _ => {}
                }
            }
            let samples = match pcm_from_payload(payload) {
                Ok(samples) => samples,
                Err(error) => return failure("invalid_input", error),
            };
            match transcribe_samples(config, rate, &samples, input.language.as_deref()) {
                Ok(segments) => Response::Ok {
                    result: ResultBody::Transcript { segments },
                },
                Err(error) => failure("inference_failure", error),
            }
        }
        Request::Infer { operation, .. } => failure(
            "unsupported_operation",
            format!("speech worker does not implement {operation}"),
        ),
        Request::Health | Request::Models => failure(
            "unsupported_operation",
            "worker control requests are handled by the broker",
        ),
    }
}

/// Real load probe: decode one second of silent audio end-to-end.
fn probe(config: &EngineConfig) -> Result<(), Box<dyn std::error::Error>> {
    let samples = vec![0.0_f32; EXPECTED_RATE as usize];
    transcribe_samples(config, EXPECTED_RATE, &samples, None).map(|_| ())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AudioChunk {
    start_sample: usize,
    end_sample: usize,
    offset_ms: u64,
}

fn transcribe_samples(
    config: &EngineConfig,
    rate: u32,
    samples: &[f32],
    language: Option<&str>,
) -> Result<Vec<TranscriptSegment>, Box<dyn std::error::Error>> {
    let chunks = split_at_silences(samples, rate as usize);
    let temp = tempfile::Builder::new()
        .prefix("evidence-speech-")
        .tempdir()?;
    let mut wav_paths = Vec::with_capacity(chunks.len());
    for (index, chunk) in chunks.iter().enumerate() {
        let mut slice = samples[chunk.start_sample..chunk.end_sample].to_vec();
        normalize_quiet_chunk(&mut slice);
        let path = temp.path().join(format!("chunk-{index:05}.wav"));
        write_pcm16_wav(&path, rate, &slice)?;
        wav_paths.push(path);
    }
    let outputs = config.transcribe_batch(&wav_paths, language)?;
    let mut all_segments = Vec::new();
    for (chunk, output) in chunks.iter().zip(outputs.iter()) {
        let chunk_duration_ms = samples_to_ms(chunk.end_sample - chunk.start_sample, rate as usize);
        let mut segments = segments_from_sherpa(output, chunk.offset_ms, chunk_duration_ms)?;
        all_segments.append(&mut segments);
    }
    Ok(all_segments)
}

/// Splits long recordings at lowest-energy 200 ms silence troughs into roughly
/// 15-20 s chunks so Parakeet-TDT stays accurate and bounded in memory.
fn split_at_silences(samples: &[f32], rate: usize) -> Vec<AudioChunk> {
    let target_max = TARGET_MAX_SECS * rate;
    if samples.len() <= target_max {
        return vec![AudioChunk {
            start_sample: 0,
            end_sample: samples.len(),
            offset_ms: 0,
        }];
    }
    let min_len = MIN_SPLIT_SECS * rate;
    let hard_max = HARD_MAX_SECS * rate;
    let win = (rate * RMS_WINDOW_MS / 1_000).max(1);
    let step = (win / 2).max(1);

    let mut chunks = Vec::new();
    let mut start = 0usize;
    while start < samples.len() {
        let remaining = samples.len() - start;
        if remaining <= target_max {
            chunks.push(AudioChunk {
                start_sample: start,
                end_sample: samples.len(),
                offset_ms: samples_to_ms(start, rate),
            });
            break;
        }
        let search_start = start + min_len;
        let search_end = (start + hard_max).min(samples.len());
        let mut best_cut = (start + target_max).min(samples.len());
        let mut best_energy = f64::INFINITY;
        let mut pos = search_start;
        while pos + win <= search_end {
            let energy: f64 = samples[pos..pos + win]
                .iter()
                .map(|&s| f64::from(s) * f64::from(s))
                .sum();
            if energy < best_energy {
                best_energy = energy;
                best_cut = pos + win / 2;
            }
            pos += step;
        }
        chunks.push(AudioChunk {
            start_sample: start,
            end_sample: best_cut,
            offset_ms: samples_to_ms(start, rate),
        });
        start = best_cut;
    }
    chunks
}

/// Normalizes quiet non-silent chunks to ~ -3 dBFS peak to work around the
/// upstream `sherpa-onnx` quiet-audio frontend issue without boosting silence.
fn normalize_quiet_chunk(samples: &mut [f32]) {
    let peak = samples
        .iter()
        .fold(0.0_f32, |acc, &sample| acc.max(sample.abs()));
    if peak > SILENCE_PEAK_FLOOR && peak < NORMALIZE_TRIGGER_PEAK {
        let gain = NORMALIZE_TARGET_PEAK / peak;
        for sample in samples.iter_mut() {
            *sample = (*sample * gain).clamp(-1.0, 1.0);
        }
    }
}

#[allow(clippy::cast_precision_loss, clippy::cast_sign_loss)]
fn samples_to_ms(sample_count: usize, rate: usize) -> u64 {
    ((sample_count as f64) * 1_000.0 / (rate as f64)).round() as u64
}

fn failure(code: &str, error: impl std::fmt::Display) -> Response {
    Response::Error {
        code: code.to_owned(),
        message: error.to_string(),
    }
}

/// Returns true for empty/`auto` or any of the 25 languages supported by
/// NVIDIA `parakeet-tdt-0.6b-v3` (ISO 639-1, common ISO 639-2, regional tags,
/// or English names).
fn is_supported_parakeet_v3_language(language: &str) -> bool {
    let raw = language.trim().to_ascii_lowercase();
    if raw.is_empty() || raw == "auto" {
        return true;
    }
    let primary = raw.split(['-', '_']).next().unwrap_or("");
    matches!(
        primary,
        "bg" | "bul"
            | "bulgarian"
            | "hr"
            | "hrv"
            | "croatian"
            | "cs"
            | "ces"
            | "cze"
            | "czech"
            | "da"
            | "dan"
            | "danish"
            | "nl"
            | "nld"
            | "dut"
            | "dutch"
            | "en"
            | "eng"
            | "english"
            | "et"
            | "est"
            | "estonian"
            | "fi"
            | "fin"
            | "finnish"
            | "fr"
            | "fra"
            | "fre"
            | "french"
            | "de"
            | "deu"
            | "ger"
            | "german"
            | "el"
            | "ell"
            | "gre"
            | "greek"
            | "hu"
            | "hun"
            | "hungarian"
            | "it"
            | "ita"
            | "italian"
            | "lv"
            | "lav"
            | "latvian"
            | "lt"
            | "lit"
            | "lithuanian"
            | "mt"
            | "mlt"
            | "maltese"
            | "pl"
            | "pol"
            | "polish"
            | "pt"
            | "por"
            | "portuguese"
            | "ro"
            | "ron"
            | "rum"
            | "romanian"
            | "sk"
            | "slk"
            | "slo"
            | "slovak"
            | "sl"
            | "slv"
            | "slovenian"
            | "es"
            | "spa"
            | "spanish"
            | "sv"
            | "swe"
            | "swedish"
            | "ru"
            | "rus"
            | "russian"
            | "uk"
            | "ukr"
            | "ukrainian"
    )
}

fn pcm_from_payload(payload: &[u8]) -> Result<Vec<f32>, String> {
    if payload.is_empty() {
        return Err("transcription payload is empty".to_owned());
    }
    if !payload.len().is_multiple_of(4) {
        return Err("f32le payload length is not a multiple of four".to_owned());
    }
    payload
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| {
            let sample = f32::from_le_bytes(*bytes);
            if sample.is_finite() {
                Ok(sample)
            } else {
                Err("f32le payload contains a non-finite sample".to_owned())
            }
        })
        .collect()
}

/// Writes mono 16-bit PCM WAV.
#[allow(clippy::cast_sign_loss)]
fn write_pcm16_wav(path: &Path, rate: u32, samples: &[f32]) -> std::io::Result<()> {
    let data_len = u32::try_from(samples.len() * 2)
        .map_err(|_| std::io::Error::other("audio is too long for a wav container"))?;
    let mut bytes = Vec::with_capacity(44 + samples.len() * 2);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        let scaled = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
        bytes.extend_from_slice(&scaled.to_le_bytes());
    }
    std::fs::write(path, bytes)
}

/// One JSON line printed by `sherpa-onnx-offline.exe`.
#[derive(Debug, Default, Deserialize)]
struct SherpaOutput {
    #[serde(default)]
    text: String,
    #[serde(default)]
    tokens: Vec<String>,
    #[serde(default)]
    timestamps: Vec<f64>,
    #[serde(default)]
    durations: Vec<f64>,
}

fn parse_sherpa_json_lines(stream: &str) -> Result<Vec<SherpaOutput>, Box<dyn std::error::Error>> {
    let mut results = Vec::new();
    for line in stream.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('{') && trimmed.ends_with('}') && trimmed.contains("\"text\"") {
            let item: SherpaOutput = serde_json::from_str(trimmed)
                .map_err(|error| format!("invalid sherpa-onnx JSON line: {error}"))?;
            results.push(item);
        }
    }
    Ok(results)
}

/// Assembles SentencePiece subword tokens into timed words and splits them into
/// readable sentence/pause segments shifted by `offset_ms`.
fn segments_from_sherpa(
    output: &SherpaOutput,
    offset_ms: u64,
    chunk_duration_ms: u64,
) -> Result<Vec<TranscriptSegment>, Box<dyn std::error::Error>> {
    let trimmed_text = output.text.trim();
    if trimmed_text.is_empty() {
        return Ok(Vec::new());
    }
    let words = assemble_words(output, offset_ms)?;
    if words.is_empty() {
        let end = offset_ms + chunk_duration_ms.max(1);
        return Ok(vec![TranscriptSegment {
            start_ms: offset_ms,
            end_ms: end,
            text: trimmed_text.to_owned(),
            confidence: None,
            words: Vec::new(),
            speaker: None,
        }]);
    }
    let mut segments = Vec::new();
    let mut current: Vec<TranscriptWord> = Vec::new();
    for word in words {
        let pause_split = current
            .last()
            .is_some_and(|prev| word.start_ms.saturating_sub(prev.end_ms) >= SEGMENT_PAUSE_GAP_MS);
        if pause_split && !current.is_empty() {
            segments.push(build_segment(std::mem::take(&mut current)));
        }
        let ends_sentence = word.text.ends_with(['.', '?', '!']);
        current.push(word);
        if ends_sentence {
            segments.push(build_segment(std::mem::take(&mut current)));
        }
    }
    if !current.is_empty() {
        segments.push(build_segment(current));
    }
    Ok(segments)
}

fn build_segment(words: Vec<TranscriptWord>) -> TranscriptSegment {
    let start_ms = words.first().map_or(0, |w| w.start_ms);
    let end_ms = words
        .last()
        .map_or(start_ms + 1, |w| w.end_ms.max(start_ms + 1));
    let text = words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    TranscriptSegment {
        start_ms,
        end_ms,
        text,
        confidence: None,
        words,
        speaker: None,
    }
}

fn assemble_words(
    output: &SherpaOutput,
    offset_ms: u64,
) -> Result<Vec<TranscriptWord>, Box<dyn std::error::Error>> {
    if output.tokens.is_empty() || output.timestamps.is_empty() {
        return Ok(Vec::new());
    }
    if output.tokens.len() != output.timestamps.len() {
        return Err(format!(
            "sherpa-onnx token count ({}) did not match timestamp count ({})",
            output.tokens.len(),
            output.timestamps.len()
        )
        .into());
    }
    let mut words: Vec<TranscriptWord> = Vec::new();
    for (idx, token) in output.tokens.iter().enumerate() {
        let ts = output.timestamps[idx];
        if !ts.is_finite() || ts < 0.0 {
            return Err(format!("token {idx} carries invalid timestamp {ts}").into());
        }
        let dur = output
            .durations
            .get(idx)
            .copied()
            .filter(|d| d.is_finite() && *d >= 0.0)
            .unwrap_or_else(|| {
                output
                    .timestamps
                    .get(idx + 1)
                    .map_or(0.08, |next| (next - ts).max(0.04))
            });
        let start_ms = offset_ms.saturating_add(seconds_to_ms(ts));
        let end_ms = offset_ms
            .saturating_add(seconds_to_ms(ts + dur))
            .max(start_ms + 1);
        let starts_new = token.starts_with(' ') || token.starts_with('\u{2581}');
        let piece = token.trim_start_matches([' ', '\u{2581}']);
        if piece.is_empty() {
            continue;
        }
        let is_punct = piece
            .chars()
            .all(|ch| matches!(ch, '.' | ',' | '?' | '!' | ';' | ':'));
        if (!starts_new || is_punct)
            && let Some(prev) = words.last_mut()
        {
            prev.text.push_str(piece);
            prev.end_ms = prev.end_ms.max(end_ms);
        } else {
            words.push(TranscriptWord {
                start_ms,
                end_ms,
                text: piece.to_owned(),
                confidence: None,
            });
        }
    }
    Ok(words)
}

#[allow(clippy::cast_sign_loss)]
fn seconds_to_ms(seconds: f64) -> u64 {
    (seconds * 1_000.0).round() as u64
}

struct PackRequest {
    model_kind: SpeechModelKind,
    model_dir: PathBuf,
    engine: PathBuf,
    runtime_dlls: Vec<PathBuf>,
    out: PathBuf,
    id: String,
    estimated_bytes: u64,
    threads: Option<usize>,
}

fn normalized_whisper_language(language: Option<&str>) -> Option<String> {
    let raw = language?.trim().to_ascii_lowercase();
    if raw.is_empty() || raw == "auto" {
        return None;
    }
    let base = raw.split(['-', '_']).next().unwrap_or(&raw);
    Some(base.to_owned())
}

fn is_valid_whisper_language_tag(language: &str) -> bool {
    let trimmed = language.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return true;
    }
    let base = trimmed
        .split(['-', '_'])
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    (2..=3).contains(&base.len()) && base.bytes().all(|b| b.is_ascii_lowercase())
}

fn pack(request: &PackRequest) -> Result<(), Box<dyn std::error::Error>> {
    if request.out.exists() {
        return Err(format!("pack directory already exists: {}", request.out.display()).into());
    }
    let model_files: Vec<(&str, &str)> = match request.model_kind {
        SpeechModelKind::NemoTransducer => vec![
            ("encoder.int8.onnx", "encoder"),
            ("decoder.int8.onnx", "decoder"),
            ("joiner.int8.onnx", "joiner"),
            ("tokens.txt", "tokens"),
        ],
        SpeechModelKind::Whisper => vec![
            ("encoder.int8.onnx", "encoder"),
            ("decoder.int8.onnx", "decoder"),
            ("tokens.txt", "tokens"),
        ],
    };
    for &(name, _) in &model_files {
        let path = request.model_dir.join(name);
        if !path.is_file() {
            return Err(format!("missing required model file {}", path.display()).into());
        }
    }
    if !request.engine.is_file() {
        return Err(format!("engine does not exist: {}", request.engine.display()).into());
    }
    let current_exe = std::env::current_exe()?;
    let worker_name = current_exe
        .file_name()
        .ok_or("worker executable has no filename")?;
    let engine_name = request
        .engine
        .file_name()
        .ok_or("engine executable has no filename")?;

    let bin_dir = request.out.join("bin");
    let models_dir = request.out.join("models");
    std::fs::create_dir_all(&bin_dir)?;
    std::fs::create_dir_all(&models_dir)?;

    let mut artifacts = Vec::new();
    let worker_rel = PathBuf::from("bin").join(worker_name);
    std::fs::copy(&current_exe, request.out.join(&worker_rel))?;
    artifacts.push(artifact("worker", &worker_rel, &request.out)?);

    let engine_rel = PathBuf::from("bin").join(engine_name);
    std::fs::copy(&request.engine, request.out.join(&engine_rel))?;
    artifacts.push(artifact("native_worker", &engine_rel, &request.out)?);

    // Place runtime DLLs (e.g. onnxruntime.dll) directly beside the native
    // engine in `bin/` so Windows loads them before C:\Windows\System32.
    for dll in &request.runtime_dlls {
        if !dll.is_file() {
            return Err(format!("runtime DLL does not exist: {}", dll.display()).into());
        }
        let dll_name = dll.file_name().ok_or("runtime DLL has no filename")?;
        let rel = PathBuf::from("bin").join(dll_name);
        std::fs::copy(dll, request.out.join(&rel))?;
        artifacts.push(artifact("runtime", &rel, &request.out)?);
    }

    let mut model_hashes = Vec::with_capacity(model_files.len());
    for &(name, role) in &model_files {
        let rel = PathBuf::from("models").join(name);
        std::fs::copy(request.model_dir.join(name), request.out.join(&rel))?;
        let art = artifact(role, &rel, &request.out)?;
        model_hashes.push(art.sha256.clone());
        artifacts.push(art);
    }

    let revision = hex::encode(Sha256::digest(model_hashes.join(":").as_bytes()));
    let mut worker_args = vec![
        "serve".to_owned(),
        "--model-kind".to_owned(),
        match request.model_kind {
            SpeechModelKind::NemoTransducer => "nemo-transducer",
            SpeechModelKind::Whisper => "whisper",
        }
        .to_owned(),
        "--engine".to_owned(),
        slash(&engine_rel),
        "--encoder".to_owned(),
        "models/encoder.int8.onnx".to_owned(),
        "--decoder".to_owned(),
        "models/decoder.int8.onnx".to_owned(),
    ];
    if request.model_kind == SpeechModelKind::NemoTransducer {
        worker_args.push("--joiner".to_owned());
        worker_args.push("models/joiner.int8.onnx".to_owned());
    }
    worker_args.extend([
        "--tokens".to_owned(),
        "models/tokens.txt".to_owned(),
        "--runtime-dir".to_owned(),
        "bin".to_owned(),
    ]);
    if let Some(threads) = request.threads {
        worker_args.push("--threads".to_owned());
        worker_args.push(threads.to_string());
    }

    let (provider, license) = match request.model_kind {
        SpeechModelKind::NemoTransducer => ("NVIDIA/sherpa-onnx", "CC-BY-4.0 / Apache-2.0"),
        SpeechModelKind::Whisper => ("OpenAI/sherpa-onnx", "MIT / Apache-2.0"),
    };
    let manifest = ModelManifest {
        schema_version: MANIFEST_VERSION,
        id: request.id.clone(),
        revision,
        provider: provider.to_owned(),
        license: license.to_owned(),
        runtime: RuntimeKind::NativeCpu,
        worker: PathBuf::from(slash(&worker_rel)),
        worker_args,
        operations: vec![Operation::TranscribeAudio],
        estimated_vram_bytes: request.estimated_bytes,
        artifacts,
    };
    manifest.verify(&request.out)?;
    std::fs::write(
        request.out.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    println!("packed {} at {}", manifest.id, request.out.display());
    Ok(())
}

fn artifact(
    role: &str,
    relative: &Path,
    root: &Path,
) -> Result<Artifact, Box<dyn std::error::Error>> {
    let bytes = std::fs::read(root.join(relative))?;
    Ok(Artifact {
        role: role.to_owned(),
        path: PathBuf::from(slash(relative)),
        sha256: hex::encode(Sha256::digest(bytes)),
    })
}

fn slash(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn resolve_pack_path(root: &Path, path: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                std::path::Component::ParentDir | std::path::Component::RootDir
            )
        })
    {
        return Err(format!("pack path escapes pack root: {}", path.display()).into());
    }
    let resolved = root.join(path).canonicalize()?;
    if !resolved.starts_with(root) {
        return Err(format!("pack path resolves outside pack: {}", path.display()).into());
    }
    Ok(resolved)
}

/// Deterministic fixture pretending to be `sherpa-onnx-offline.exe` in tests.
fn speech_fixture(arguments: &[OsString]) -> Result<(), Box<dyn std::error::Error>> {
    let wavs: Vec<PathBuf> = arguments
        .iter()
        .map(PathBuf::from)
        .filter(|arg| !arg.to_string_lossy().starts_with("--"))
        .collect();
    if wavs.is_empty() {
        return Err("speech-fixture received no wav paths".into());
    }
    for wav in wavs {
        let bytes = std::fs::read(&wav)?;
        if bytes.len() < 44 || &bytes[0..4] != b"RIFF" {
            return Err(format!("fixture input {} is not a WAV", wav.display()).into());
        }
        let samples = &bytes[44..];
        let silent = samples
            .as_chunks::<2>()
            .0
            .iter()
            .all(|pair| i16::from_le_bytes(*pair) == 0);
        if silent {
            println!(
                r#"{{"lang":"","text":"","timestamps":[],"durations":[],"tokens":[],"words":[]}}"#
            );
        } else {
            println!(
                r#"{{"lang":"","text":"Fixture speech.","timestamps":[0.00,0.20,0.40,0.88],"durations":[0.20,0.20,0.48,0.08],"tokens":[" Fix","ture"," speech","."],"words":[]}}"#
            );
        }
    }
    Ok(())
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
    fn silence_splitter_keeps_short_clips_whole_and_cuts_long_audio_at_silence() {
        let short = vec![0.2_f32; 10 * EXPECTED_RATE as usize];
        let chunks = split_at_silences(&short, EXPECTED_RATE as usize);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].offset_ms, 0);

        // 30 s audio with a clear 1 s silence around 16.0..17.0 s.
        let rate = EXPECTED_RATE as usize;
        let mut long = vec![0.3_f32; 30 * rate];
        for sample in &mut long[16 * rate..17 * rate] {
            *sample = 0.0;
        }
        let chunks = split_at_silences(&long, rate);
        assert_eq!(chunks.len(), 2);
        assert!(
            chunks[0].end_sample >= 16 * rate && chunks[0].end_sample <= 17 * rate,
            "cut should land inside the 16..17 s silence, got sample {}",
            chunks[0].end_sample
        );
        assert_eq!(chunks[1].start_sample, chunks[0].end_sample);
        assert_eq!(chunks[1].end_sample, long.len());
    }

    #[test]
    fn quiet_chunk_normalizer_boosts_quiet_speech_but_leaves_silence_alone() {
        let mut silence = vec![0.001_f32; 160];
        normalize_quiet_chunk(&mut silence);
        assert!((silence[0] - 0.001).abs() < 1e-6);

        let mut quiet = vec![0.05_f32; 160];
        normalize_quiet_chunk(&mut quiet);
        assert!((quiet[0] - NORMALIZE_TARGET_PEAK).abs() < 1e-4);
    }

    #[test]
    fn sherpa_subword_tokens_assemble_into_words_and_sentences_with_offset() {
        let output: SherpaOutput = serde_json::from_str(
            r#"{"text":"Ask not. Do it.","timestamps":[0.0,0.24,0.4,0.8,1.2,1.6,1.9],"durations":[0.24,0.16,0.32,0.08,0.32,0.24,0.08],"tokens":[" A","sk"," not","."," Do"," it","."]}"#,
        )
        .unwrap();
        let segments = segments_from_sherpa(&output, 15_000, 3_000).unwrap();
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].text, "Ask not.");
        assert_eq!((segments[0].start_ms, segments[0].end_ms), (15_000, 15_880));
        assert_eq!(segments[0].words.len(), 2);
        assert_eq!(segments[0].words[0].text, "Ask");
        assert_eq!(segments[0].words[1].text, "not.");
        assert_eq!(segments[1].text, "Do it.");
        assert_eq!((segments[1].start_ms, segments[1].end_ms), (16_200, 16_980));
    }

    #[test]
    fn language_filter_accepts_parakeet_25_languages_and_refuses_unsupported() {
        for ok in [
            "", "auto", "en", "en-US", "es", "es-MX", "fr", "de", "uk", "ru",
        ] {
            assert!(
                is_supported_parakeet_v3_language(ok),
                "{ok} should be supported"
            );
        }
        for bad in ["ja", "zh", "ar", "ko"] {
            assert!(
                !is_supported_parakeet_v3_language(bad),
                "{bad} should fail closed"
            );
        }
    }
}
